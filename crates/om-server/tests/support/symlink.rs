use std::path::Path;

/// Windows runners can lack SeCreateSymbolicLinkPrivilege even inside a temp directory.
pub(super) fn file_link(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_file(target, link);
    #[cfg(windows)]
    {
        const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
        if result
            .as_ref()
            .is_err_and(|err| err.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD))
        {
            return false;
        }
    }
    result.unwrap();
    true
}
