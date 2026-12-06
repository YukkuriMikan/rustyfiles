//! Tries the parts of the helper that need no administrator rights: who the user is, whether the task is there, and that a helper
//! started from anywhere but Program Files is not believed (`serve` from target\debug answers, the app refuses it).
//! `cargo run -p rf-elevate --example elevate_probe` (builds the helper first: `cargo build -p rf-elevate`).

fn main() {
    let sid = rf_elevate::win::user_sid();
    println!("user: {sid:?}");
    println!("this process elevated: {}", rf_elevate::win::is_elevated());
    println!("installed copy would be: {}", rf_elevate::win::installed_exe().display());
    let Some(sid) = sid else { return };
    println!("task there: {}", rf_elevate::win::task_exists(&sid));
    println!("call without a helper: {:?}", rf_elevate::win::call(&rf_elevate::Request::Version));

    // a helper from target\debug, as a program squatting on the pipe would be
    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join(rf_elevate::EXE_NAME);
    let mut child = std::process::Command::new(&exe).arg("serve").spawn().expect("the helper beside (cargo build -p rf-elevate)");
    std::thread::sleep(std::time::Duration::from_millis(500));
    println!("call to a helper outside Program Files: {:?}", rf_elevate::win::call(&rf_elevate::Request::Version));
    let _ = child.kill();
}
