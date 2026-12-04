use std::path::Path;

pub fn make_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let result = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    match result {
        Ok(()) => true,
        #[cfg(windows)]
        Err(err) if err.raw_os_error() == Some(1314) => {
            eprintln!("symlink test requires Windows Developer Mode or symlink privileges: {err}");
            false
        }
        Err(err) => panic!("failed to create symlink {}: {err}", link.display()),
    }
}
