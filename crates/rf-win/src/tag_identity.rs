//! Find a tagged NTFS object without watching folders, reading its contents or
//! asking for volume privileges. Handles only live for one background request.
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf, Prefix};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_DESCRIPTOR,
    FILE_ID_DESCRIPTOR_0, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileIdType, GetFileInformationByHandle, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, OPEN_EXISTING, OpenFileById,
};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub volume: u32,
    pub index: u64,
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the sole owner of a successful CreateFileW or OpenFileById.
        unsafe { let _ = CloseHandle(self.0); }
    }
}

fn open(p: &Path) -> Option<Handle> {
    let name = crate::wide::long_path(p);
    // SAFETY: name is NUL terminated. Inspect the link itself, not its target.
    unsafe {
        CreateFileW(PCWSTR(name.as_ptr()), FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, None)
    }.ok().map(Handle)
}

fn info(h: &Handle) -> Option<(Identity, u32)> {
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle stays open throughout the call.
    unsafe { GetFileInformationByHandle(h.0, &mut i) }.ok()?;
    let index = (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64;
    // NTFS can tunnel creation times across names during a rename. Compare
    // the complete file reference (including its sequence) on the same volume.
    (index != 0).then_some((Identity { volume: i.dwVolumeSerialNumber, index }, i.nNumberOfLinks))
}

fn final_name(h: &Handle) -> Option<PathBuf> {
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: the API receives the length of this writable slice.
        let n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        if n == 0 || n > 32768 { return None; }
        if n < buf.len() { return Some(crate::wide::strip_verbatim_prefix(&buf[..n])); }
        buf.resize(n + 1, 0);
    }
}

struct Volume {
    root: Handle,
    serial: u32,
}

impl Volume {
    fn local(letter: u8) -> Option<Self> {
        use crate::drives::{DriveKind, kind_of};
        if !matches!(kind_of(letter as char), DriveKind::Fixed | DriveKind::Removable) { return None; }
        let root = open(Path::new(&format!("{}:\\", letter as char)))?;
        let mut fs = [0u16; 32];
        let mut serial = 0;
        // SAFETY: the directory, output buffer and serial are live for the call.
        unsafe { GetVolumeInformationByHandleW(root.0, None, Some(&mut serial), None, None, Some(&mut fs)) }.ok()?;
        crate::wide::from_wide(&fs).eq_ignore_ascii_case("NTFS").then_some(Self { root, serial })
    }

    fn find(&self, id: Identity) -> Option<Handle> {
        let desc = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: FileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id.index as i64 },
        };
        // SAFETY: the descriptor contains a 64-bit NTFS ID. The root handle
        // is only a volume hint. No raw disk access or backup privilege is used.
        unsafe {
            OpenFileById(self.root.0, &desc, FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        }.ok().map(Handle)
    }
}

#[derive(Default)]
pub struct Volumes(HashMap<u8, Option<Volume>>);

pub enum Lookup {
    At(PathBuf),
    // An unrelated object now occupies the path, or the tagged file was recycled.
    Detached,
    Unknown,
}

impl Volumes {
    fn volume(&mut self, p: &Path) -> Option<&Volume> {
        let Component::Prefix(prefix) = p.components().next()? else { return None };
        let (Prefix::Disk(d) | Prefix::VerbatimDisk(d)) = prefix.kind() else { return None };
        if !p.is_absolute() { return None; }
        self.0.entry(d).or_insert_with(|| Volume::local(d)).as_ref()
    }

    pub fn identity(&mut self, path: &Path) -> Option<Identity> {
        let volume = self.volume(path)?;
        let (id, _) = info(&open(path)?)?;
        (id.volume == volume.serial).then_some(id)
    }

    pub fn resolve(&mut self, original: &Path, id: Identity) -> Lookup {
        let Some(volume) = self.volume(original) else { return Lookup::Unknown };
        if volume.serial != id.volume { return Lookup::Unknown; }
        // Prefer the user's exact link when several names point to one file.
        let current = open(original).and_then(|h| info(&h));
        if let Some((found, _)) = current && found == id {
            return Lookup::At(original.to_owned());
        }
        let unresolved = if current.is_some() { Lookup::Detached } else { Lookup::Unknown };
        let Some(h) = volume.find(id) else { return unresolved };
        // Check the opened object and do not guess between multiple hard links.
        if info(&h) != Some((id, 1)) { return unresolved; }
        let Some(path) = final_name(&h) else { return unresolved };
        if path.components().any(|p| p.as_os_str().eq_ignore_ascii_case("$Recycle.Bin")) {
            return Lookup::Detached;
        }
        if open(&path).and_then(|file| info(&file)) != Some((id, 1)) { return unresolved; }
        Lookup::At(path)
    }
}
