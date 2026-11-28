use std::{
    fs::{self, OpenOptions},
    io::Read,
    path::{Component, Path, PathBuf},
};

use pawork_policy::{canonicalize_platform, relative_to_root};

use crate::{resolve_relative_path, WorkspacePathError};

use super::{error::ResourceFileError, source::ResourceIssue};

fn read_utf8_bounded(path: &Path, max_file_bytes: u64) -> Result<String, ResourceFileError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ResourceFileError::NotFound)
        }
        Err(error) => return Err(ResourceFileError::Io(error)),
    };
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ResourceFileError::NotFound)
        }
        Err(error) => return Err(ResourceFileError::Io(error)),
    };
    if !metadata.is_file() {
        return Err(ResourceFileError::NotRegularFile);
    }
    if metadata.len() > max_file_bytes {
        return Err(ResourceFileError::TooLarge {
            limit: max_file_bytes,
            actual: metadata.len(),
        });
    }
    let mut bytes = Vec::with_capacity(
        usize::try_from(metadata.len().min(max_file_bytes).min(64 * 1024)).unwrap_or_default(),
    );
    file.take(max_file_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_file_bytes {
        return Err(ResourceFileError::TooLarge {
            limit: max_file_bytes,
            actual: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        });
    }
    String::from_utf8(bytes).map_err(|_| ResourceFileError::InvalidUtf8)
}

pub(crate) fn read_utf8_bounded_within(
    path: &Path,
    root: &Path,
    max_file_bytes: u64,
) -> Result<String, ResourceFileError> {
    let canonical = canonical_within(path, root)?;
    read_utf8_bounded(&canonical, max_file_bytes)
}

pub(crate) fn sorted_children(
    directory: &Path,
    maximum: usize,
) -> Result<Vec<PathBuf>, ResourceFileError> {
    let mut paths = match fs::read_dir(directory) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(ResourceFileError::Io(error)),
    };
    paths.sort_by_key(|path| path_key(path));
    paths.truncate(maximum);
    Ok(paths)
}

pub(crate) fn sorted_children_within(
    directory: &Path,
    root: &Path,
    maximum: usize,
) -> Result<Vec<PathBuf>, ResourceFileError> {
    let canonical = match canonical_within(directory, root) {
        Ok(path) => path,
        Err(ResourceFileError::NotFound) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    sorted_children(&canonical, maximum)
}

fn canonical_within(path: &Path, root: &Path) -> Result<PathBuf, ResourceFileError> {
    let canonical_root = canonicalize_platform(root).map_err(ResourceFileError::Io)?;
    // Directory enumeration returns paths under the canonical root. Other callers
    // supply the original relative spelling, which policy must check before resolving links.
    let relative = relative_to_root(path, root)
        .or_else(|| relative_to_root(path, &canonical_root))
        .ok_or(ResourceFileError::OutsideRoot)?;
    let relative = relative.to_str().ok_or(ResourceFileError::OutsideRoot)?;
    let resolved = resolve_relative_path(&[canonical_root], relative).map_err(|error| match error {
        WorkspacePathError::NonRegular => ResourceFileError::NotRegularFile,
        WorkspacePathError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ResourceFileError::NotFound
        }
        WorkspacePathError::Io(error) => ResourceFileError::Io(error),
        _ => ResourceFileError::OutsideRoot,
    })?;
    Ok(resolved.absolute)
}

pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(crate) fn workspace_relative_key(path: &Path, root: &Path) -> String {
    relative_to_root(path, root).map_or_else(
        || {
            path_key(
                path.file_name()
                    .map_or_else(|| Path::new("resource"), Path::new),
            )
        },
        |relative| path_key(&relative),
    )
}

/// 资源 id / 参数名共用校验：非空，且仅由 ASCII 字母数字与 `-`、`_`（可选 `.`）组成。
pub(crate) fn is_valid_identifier(id: &str, allow_dot: bool) -> bool {
    !id.is_empty()
        && id.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'_')
                || (allow_dot && byte == b'.')
        })
}

/// 资源声明的相对路径校验：拒绝空串（含纯空白）、绝对路径、`..`、Windows 盘符前缀，
/// 以及不含正常分量的路径；允许普通相对路径与 `./` 前缀。
pub(crate) fn is_safe_relative_reference(raw: &str) -> bool {
    if raw.trim().is_empty() {
        return false;
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            _ => return false,
        }
    }
    has_normal
}

/// TOML 解析的共用样板：解析失败时返回带 `issue_code` / `message` 的 [`ResourceIssue`]。
pub(crate) fn parse_toml_resource<T: serde::de::DeserializeOwned>(
    content: &str,
    issue_code: &str,
    message: &str,
) -> Result<T, ResourceIssue> {
    toml::from_str(content).map_err(|_| ResourceIssue::error(issue_code, message))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn bounded_reader_rejects_large_and_invalid_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let large = temp.path().join("large");
        fs::write(&large, b"1234").expect("write");
        assert!(matches!(
            read_utf8_bounded(&large, 3),
            Err(ResourceFileError::TooLarge { .. })
        ));
        let invalid = temp.path().join("invalid");
        fs::write(&invalid, [0xff]).expect("write");
        assert!(matches!(
            read_utf8_bounded(&invalid, 3),
            Err(ResourceFileError::InvalidUtf8)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn bounded_reader_rejects_symlink_outside_root() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        fs::write(outside.path().join("secret"), "secret").expect("outside file");
        symlink(outside.path().join("secret"), root.path().join("linked")).expect("symlink");
        assert!(matches!(
            read_utf8_bounded_within(&root.path().join("linked"), root.path(), 1024),
            Err(ResourceFileError::OutsideRoot)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn bounded_reader_rejects_git_target_and_non_regular_file() {
        use std::os::unix::{fs::symlink, net::UnixListener};

        let root = tempfile::tempdir().expect("root");
        fs::create_dir(root.path().join(".git")).expect("git dir");
        fs::write(root.path().join(".git/config"), "private").expect("git config");
        symlink(".git/config", root.path().join("linked")).expect("symlink");
        assert!(matches!(
            read_utf8_bounded_within(&root.path().join("linked"), root.path(), 1024),
            Err(ResourceFileError::OutsideRoot)
        ));
        let socket = root.path().join("socket");
        let _listener = UnixListener::bind(&socket).expect("socket");
        assert!(matches!(
            read_utf8_bounded_within(&socket, root.path(), 1024),
            Err(ResourceFileError::NotRegularFile)
        ));
    }

    #[test]
    fn identifier_allows_dot_only_when_requested() {
        for id in ["abc", "ABC123", "a-b_c"] {
            assert!(
                is_valid_identifier(id, true),
                "expected {id:?} valid with dot"
            );
            assert!(
                is_valid_identifier(id, false),
                "expected {id:?} valid without dot"
            );
        }
        for id in ["a.b", "a.b-c_d", "x.y.z"] {
            assert!(
                is_valid_identifier(id, true),
                "expected {id:?} valid with dot"
            );
        }
        assert!(!is_valid_identifier("a.b", false));
        for id in ["", "a b", "a/b", "aé"] {
            assert!(
                !is_valid_identifier(id, true),
                "expected {id:?} invalid with dot"
            );
        }
    }

    #[test]
    fn relative_reference_accepts_only_safe_normal_paths() {
        for reference in [
            "foo",
            "foo/bar",
            "./foo",
            "foo/./bar",
            "foo/bar.txt",
            "foo/.",
        ] {
            assert!(
                is_safe_relative_reference(reference),
                "expected {reference:?} safe"
            );
        }
        for reference in [
            "",
            "   ",
            ".",
            "./",
            "..",
            "foo/../bar",
            "/abs",
            "C:foo",
            "C:/foo",
        ] {
            assert!(
                !is_safe_relative_reference(reference),
                "expected {reference:?} unsafe"
            );
        }
    }

    #[test]
    fn toml_resource_parse_reports_issue_on_error() {
        let parsed: BTreeMap<String, String> =
            parse_toml_resource("key = \"value\"", "test_code", "boom").expect("valid TOML");
        assert_eq!(parsed.get("key").map(String::as_str), Some("value"));

        let issue = parse_toml_resource::<BTreeMap<String, String>>(
            "key = [unclosed",
            "test_parse",
            "bad TOML",
        )
        .expect_err("invalid TOML must fail");
        assert_eq!(issue.code, "test_parse");
        assert_eq!(issue.message, "bad TOML");
    }
}
