//! Pure, deterministic ES module specifier resolver (LLD pure function box).

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTarget {
    GiNamespace {
        name: String,
        version: Option<String>,
    },
    BuiltinSystem,
    BuiltinGettext,
    BuiltinCairo,
    BuiltinConsole,
    ResourceModule {
        canonical_uri: String,
        resource_path: String,
    },
    FileModule {
        canonical_uri: String,
        path: PathBuf,
    },
}

/// Pure function: normalize `.` and `..` path components without touching disk.
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Pure function: convert a filesystem path to a canonical `file://` URI.
pub fn path_to_file_uri(path: &Path) -> String {
    let norm = normalize_path(path);
    format!("file://{}", norm.to_string_lossy())
}

/// Pure function: parse a `gi://Namespace[?version=X.Y]` specifier.
pub fn parse_gi_specifier(specifier: &str) -> Option<(String, Option<String>)> {
    let rest = specifier.strip_prefix("gi://")?;
    if rest.is_empty() {
        return None;
    }
    if let Some((ns, query)) = rest.split_once('?') {
        if ns.is_empty() {
            return None;
        }
        let mut version = None;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "version" && !v.is_empty() {
                    version = Some(v.to_string());
                }
            }
        }
        Some((ns.to_string(), version))
    } else {
        Some((rest.to_string(), None))
    }
}

/// Resolve an ES module specifier relative to an optional referrer URI/path and search paths.
pub fn resolve_specifier(
    referrer: Option<&str>,
    specifier: &str,
    search_paths: &[PathBuf],
) -> Result<ResolvedTarget, String> {
    if let Some((name, version)) = parse_gi_specifier(specifier) {
        return Ok(ResolvedTarget::GiNamespace { name, version });
    }
    if specifier == "system" {
        return Ok(ResolvedTarget::BuiltinSystem);
    }
    if specifier == "gettext" {
        return Ok(ResolvedTarget::BuiltinGettext);
    }
    if specifier == "cairo" {
        return Ok(ResolvedTarget::BuiltinCairo);
    }
    if specifier == "console" {
        return Ok(ResolvedTarget::BuiltinConsole);
    }
    if let Some(res_path) = specifier.strip_prefix("resource://") {
        let p = normalize_path(Path::new(res_path));
        let mut norm = p.to_string_lossy().into_owned();
        if !norm.starts_with('/') {
            norm.insert(0, '/');
        }
        return Ok(ResolvedTarget::ResourceModule {
            canonical_uri: format!("resource://{norm}"),
            resource_path: norm,
        });
    }
    if let Some(file_path) = specifier.strip_prefix("file://") {
        let p = normalize_path(Path::new(file_path));
        return Ok(ResolvedTarget::FileModule {
            canonical_uri: path_to_file_uri(&p),
            path: p,
        });
    }
    if specifier.starts_with("./") || specifier.starts_with("../") {
        if let Some(ref_res) = referrer.and_then(|r| r.strip_prefix("resource://")) {
            let base_dir = Path::new(ref_res)
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            let candidate = normalize_path(&base_dir.join(specifier));
            let mut norm = candidate.to_string_lossy().into_owned();
            if !norm.starts_with('/') {
                norm.insert(0, '/');
            }
            return Ok(ResolvedTarget::ResourceModule {
                canonical_uri: format!("resource://{norm}"),
                resource_path: norm,
            });
        }
        let base_dir = referrer
            .map(|r| r.strip_prefix("file://").unwrap_or(r))
            .map(Path::new)
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let candidate = normalize_path(&base_dir.join(specifier));
        return Ok(ResolvedTarget::FileModule {
            canonical_uri: path_to_file_uri(&candidate),
            path: candidate,
        });
    }
    if specifier.starts_with('/') {
        let p = normalize_path(Path::new(specifier));
        return Ok(ResolvedTarget::FileModule {
            canonical_uri: path_to_file_uri(&p),
            path: p,
        });
    }
    for dir in search_paths {
        for suffix in ["", ".mjs", ".js"] {
            let candidate = normalize_path(&dir.join(format!("{specifier}{suffix}")));
            if candidate.is_file() {
                return Ok(ResolvedTarget::FileModule {
                    canonical_uri: path_to_file_uri(&candidate),
                    path: candidate,
                });
            }
        }
    }
    Err(format!("Unable to resolve module specifier '{specifier}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_gi_and_builtins_purely() {
        assert_eq!(
            resolve_specifier(None, "gi://GLib", &[]).unwrap(),
            ResolvedTarget::GiNamespace {
                name: "GLib".into(),
                version: None,
            }
        );
        assert_eq!(
            resolve_specifier(None, "gi://GLib?version=2.0", &[]).unwrap(),
            ResolvedTarget::GiNamespace {
                name: "GLib".into(),
                version: Some("2.0".into()),
            }
        );
        assert_eq!(
            resolve_specifier(None, "system", &[]).unwrap(),
            ResolvedTarget::BuiltinSystem
        );
        assert_eq!(
            resolve_specifier(None, "gettext", &[]).unwrap(),
            ResolvedTarget::BuiltinGettext
        );
        assert_eq!(
            resolve_specifier(None, "cairo", &[]).unwrap(),
            ResolvedTarget::BuiltinCairo
        );
        assert_eq!(
            resolve_specifier(None, "console", &[]).unwrap(),
            ResolvedTarget::BuiltinConsole
        );
    }

    #[test]
    fn resolves_relative_esm_paths() {
        let res = resolve_specifier(Some("file:///app/src/main.mjs"), "./helper.mjs", &[]).unwrap();
        assert_eq!(
            res,
            ResolvedTarget::FileModule {
                canonical_uri: "file:///app/src/helper.mjs".into(),
                path: PathBuf::from("/app/src/helper.mjs"),
            }
        );
        let parent =
            resolve_specifier(Some("file:///app/src/sub/mod.mjs"), "../util.mjs", &[]).unwrap();
        assert_eq!(
            parent,
            ResolvedTarget::FileModule {
                canonical_uri: "file:///app/src/util.mjs".into(),
                path: PathBuf::from("/app/src/util.mjs"),
            }
        );
    }

    #[test]
    fn resolves_gresource_absolute_and_relative() {
        let abs = resolve_specifier(
            None,
            "resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js",
            &[],
        )
        .unwrap();
        assert_eq!(
            abs,
            ResolvedTarget::ResourceModule {
                canonical_uri: "resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js"
                    .into(),
                resource_path: "/org/gnome/Shell/Extensions/js/extensions/prefs.js".into(),
            }
        );

        let sibling = resolve_specifier(
            Some("resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js"),
            "./sharedInternals.js",
            &[],
        )
        .unwrap();
        assert_eq!(
            sibling,
            ResolvedTarget::ResourceModule {
                canonical_uri:
                    "resource:///org/gnome/Shell/Extensions/js/extensions/sharedInternals.js".into(),
                resource_path: "/org/gnome/Shell/Extensions/js/extensions/sharedInternals.js"
                    .into(),
            }
        );

        let parent = resolve_specifier(
            Some("resource:///org/gnome/Shell/Extensions/js/extensions/sharedInternals.js"),
            "../misc/config.js",
            &[],
        )
        .unwrap();
        assert_eq!(
            parent,
            ResolvedTarget::ResourceModule {
                canonical_uri: "resource:///org/gnome/Shell/Extensions/js/misc/config.js".into(),
                resource_path: "/org/gnome/Shell/Extensions/js/misc/config.js".into(),
            }
        );
    }
}
