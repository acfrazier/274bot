//! Local navigation asset paths shared by the build script and runtime.

use std::path::{Component, Path, PathBuf};

/// Install-relative paths for the navigation pack and raw collision flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactLayout {
    pub dir: PathBuf,
    pub relative_pack: PathBuf,
    pub relative_flags: PathBuf,
}

/// `nav/<revision>/…` keeps local navigation assets for each revision separate.
pub fn artifact_layout(revision: u16) -> ArtifactLayout {
    let dir = PathBuf::from("nav").join(revision.to_string());
    ArtifactLayout {
        relative_pack: dir.join("274bot.navpack"),
        relative_flags: dir.join("274bot.navflags"),
        dir,
    }
}

/// Only the current product inputs: a pack and its raw collision flags.
pub fn staged_payloads(layout: &ArtifactLayout) -> [(&Path, &str); 2] {
    [
        (&layout.relative_pack, "navpack"),
        (&layout.relative_flags, "navflags"),
    ]
}

/// Remove legacy sibling copies left in a reused product resource directory.
pub fn remove_legacy_sidecars(
    layout: &ArtifactLayout,
    resource_root: &Path,
) -> std::io::Result<()> {
    for name in ["274bot.navreach", "274bot.navcanlight", "274bot.navpois"] {
        let path = resource_root.join(&layout.dir).join(name);
        if let Err(error) = std::fs::remove_file(path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Default local source root used by the navigation generator and host build.
pub fn local_asset_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join("target/local-data")
}

/// Stage a payload without changing a source that is already at its destination.
pub fn stage_payload(source: &Path, destination: &Path) -> std::io::Result<()> {
    let source_path = source.canonicalize()?;
    match destination.canonicalize() {
        Ok(destination_path) if destination_path == source_path => return Ok(()),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::fs::copy(source, destination)?;
    let mut permissions = std::fs::metadata(destination)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o200);
    }
    #[cfg(not(unix))]
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "Windows Permissions exposes only the read-only attribute, which staging must clear."
    )]
    permissions.set_readonly(false);
    std::fs::set_permissions(destination, permissions)
}

/// Resource root for staged navigation payloads: `BOT_NAV_RESOURCE_DIR` when
/// set, otherwise the Cargo profile directory containing ordinary binaries.
pub fn resource_root_for_build(
    out_dir: &Path,
    override_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(dir) = override_dir {
        if dir.as_os_str().is_empty() {
            return Err("BOT_NAV_RESOURCE_DIR is empty".into());
        }
        if dir.is_absolute() {
            return Ok(dir.to_path_buf());
        }
        if dir
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(format!(
                "resource directory {} must not escape its root",
                dir.display()
            ));
        }
        return std::env::current_dir()
            .map(|cwd| cwd.join(dir))
            .map_err(|error| format!("working directory: {error}"));
    }
    let build_dir = out_dir
        .parent()
        .and_then(Path::parent)
        .filter(|build| build.file_name().is_some_and(|name| name == "build"))
        .ok_or_else(|| {
            format!(
                "unexpected build script output layout {}",
                out_dir.display()
            )
        })?;
    build_dir.parent().map(Path::to_path_buf).ok_or_else(|| {
        format!(
            "unexpected build script output layout {}",
            out_dir.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{artifact_layout, remove_legacy_sidecars, staged_payloads};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn staging_keeps_only_the_pack_and_flags_and_removes_stale_sidecars() {
        let layout = artifact_layout(289);
        let staged_paths = staged_payloads(&layout).map(|(path, _)| path.to_path_buf());
        assert_eq!(
            staged_paths,
            [layout.relative_pack.clone(), layout.relative_flags.clone()]
        );

        let root = std::env::temp_dir().join(format!(
            "274bot-nav-assets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join(&layout.dir)).unwrap();
        fs::write(root.join(&layout.relative_pack), b"pack").unwrap();
        fs::write(root.join(&layout.relative_flags), b"flags").unwrap();
        let legacy_sidecars = [
            layout.dir.join("274bot.navreach"),
            layout.dir.join("274bot.navcanlight"),
            layout.dir.join("274bot.navpois"),
        ];
        for relative in &legacy_sidecars {
            fs::write(root.join(relative), b"legacy").unwrap();
        }

        remove_legacy_sidecars(&layout, &root).unwrap();

        assert_eq!(fs::read(root.join(&layout.relative_pack)).unwrap(), b"pack");
        assert_eq!(
            fs::read(root.join(&layout.relative_flags)).unwrap(),
            b"flags"
        );
        assert!(legacy_sidecars
            .iter()
            .all(|relative| !root.join(relative).exists()));
        fs::remove_dir_all(root).unwrap();
    }
}
