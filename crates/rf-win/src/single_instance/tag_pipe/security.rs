//! The desktop cannot necessarily open an OpenSSH process, even for a limited
//! image query. Keep identity checks local to the tag pipe and the CLI process.
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    BuildTrusteeWithSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT, SetEntriesInAclW, SetSecurityInfo,
};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{GetCurrentProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::core::PCWSTR;

use crate::wide::wide;

pub(crate) struct LocalMemory(HLOCAL);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        // SAFETY: each allocation returned by the security APIs below has one owner.
        unsafe { let _ = LocalFree(Some(self.0)); }
    }
}

/// Check the connecting account at pipe open. The SSH logon may forbid the
/// desktop from reading the client's token. No group (including administrators)
/// gets access by default. Never substitute the default pipe ACL on failure.
pub(crate) fn pipe_descriptor() -> windows::core::Result<LocalMemory> {
    let sid = crate::dock::startuser::current_sid().ok_or(windows::Win32::Foundation::E_ACCESSDENIED)?;
    let text = wide(&format!("D:P(A;;GA;;;{sid})"));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(text.as_ptr()), SDDL_REVISION_1, &mut sd, None)?; }
    Ok(LocalMemory(HLOCAL(sd.0)))
}

impl LocalMemory {
    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.0.0, bInheritHandle: false.into() }
    }
}

/// Only the short-lived session-0 CLI needs this. Add only the right to query
/// our own image/session for our account. Keep the existing DACL including any
/// denies. No token, executable file, service or desktop process is modified.
pub(super) fn allow_own_image_query() -> windows::core::Result<()> {
    let sid = crate::dock::startuser::current_sid().ok_or(windows::Win32::Foundation::E_ACCESSDENIED)?;
    let text = wide(&sid);
    // SAFETY: the pseudo-handle is always the caller. The existing ACL borrows
    // the descriptor, and both ACLs and the SID stay live through SetSecurityInfo.
    unsafe {
        let process = GetCurrentProcess();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut old = std::ptr::null_mut();
        GetSecurityInfo(process, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut old), None, Some(&mut sd)).ok()?;
        let _descriptor = LocalMemory(HLOCAL(sd.0));
        if old.is_null() { return Ok(()); }

        let mut user = PSID::default();
        ConvertStringSidToSidW(PCWSTR(text.as_ptr()), &mut user)?;
        let _user = LocalMemory(HLOCAL(user.0));
        let mut grant = EXPLICIT_ACCESS_W {
            grfAccessPermissions: PROCESS_QUERY_LIMITED_INFORMATION.0,
            grfAccessMode: GRANT_ACCESS,
            ..Default::default()
        };
        BuildTrusteeWithSidW(&mut grant.Trustee, Some(user));
        let mut acl = std::ptr::null_mut();
        SetEntriesInAclW(Some(&[grant]), Some(old), &mut acl).ok()?;
        let _acl = LocalMemory(HLOCAL(acl.cast()));
        SetSecurityInfo(process, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(acl), None).ok()
    }
}

#[test]
fn only_the_current_account_can_open_a_tag_pipe() {
    use windows::Win32::Security::{ACCESS_ALLOWED_ACE, EqualSid, GetAce, GetSecurityDescriptorDacl};
    let descriptor = pipe_descriptor().unwrap();
    let sid = wide(&crate::dock::startuser::current_sid().unwrap());
    let mut acl = std::ptr::null_mut();
    let mut present = Default::default();
    let mut defaulted = Default::default();
    // SAFETY: the descriptor owns the DACL, its sole entry and that entry's SID.
    unsafe {
        GetSecurityDescriptorDacl(PSECURITY_DESCRIPTOR(descriptor.0.0), &mut present, &mut acl, &mut defaulted).unwrap();
        assert!(present.as_bool() && !acl.is_null());
        assert_eq!((*acl).AceCount, 1);
        let mut entry = std::ptr::null_mut();
        GetAce(acl, 0, &mut entry).unwrap();
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        assert_eq!((*entry).Header.AceType, 0); // ACCESS_ALLOWED_ACE_TYPE
        let mut user = PSID::default();
        ConvertStringSidToSidW(PCWSTR(sid.as_ptr()), &mut user).unwrap();
        let _user = LocalMemory(HLOCAL(user.0));
        EqualSid(user, PSID(std::ptr::addr_of_mut!((*entry).SidStart).cast())).unwrap();
    }
}
