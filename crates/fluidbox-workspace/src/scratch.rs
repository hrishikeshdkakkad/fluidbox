//! Empty sessions share only the immutable bytes of a server-generated
//! repository. Neither a live workspace nor its baseline ever seeds the cache.
use super::{
    materialize_local, pack_workspace, session_workspace_root, unpack_archive,
    MaterializedWorkspace, WorkspaceError,
};
use once_cell::sync::OnceCell;
use std::path::Path;
use uuid::Uuid;

struct Template {
    archive: Vec<u8>,
    commit: String,
}

fn build_template() -> Result<Template, WorkspaceError> {
    let tmp = tempfile::tempdir()?;
    let empty = tmp.path().join("empty");
    std::fs::create_dir(&empty)?;
    let id = Uuid::now_v7();
    let ws = materialize_local(tmp.path(), id, &empty)?;
    let commit = ws
        .base_commit
        .ok_or_else(|| WorkspaceError::Git("scratch template has no baseline commit".into()))?;
    let archive = pack_workspace(&session_workspace_root(tmp.path(), id))?.bytes;
    Ok(Template { archive, commit })
}

/// Materialize an empty, git-backed workspace. The first caller creates the
/// template. A failure is retryable. Concurrent unpacking uses distinct files
/// for the sandbox and for the private baseline, with no shared inodes.
pub fn materialize_scratch(
    data_dir: &Path,
    session: Uuid,
) -> Result<MaterializedWorkspace, WorkspaceError> {
    static TEMPLATE: OnceCell<Template> = OnceCell::new();
    let template = TEMPLATE.get_or_try_init(build_template)?;
    let root = session_workspace_root(data_dir, session);
    // Only the process's own empty template reaches this path.
    unpack_archive(&template.archive, &root, u64::MAX)?;
    Ok(MaterializedWorkspace {
        host_dir: root.join("repo"),
        base_commit: Some(template.commit.clone()),
        file_count: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::{collect_diff, CollectionOutcome, DiffCaps};
    use std::fs;

    #[test]
    fn scratch_isolates_sessions_and_collects_against_private_baseline() {
        let tmp = tempfile::tempdir().unwrap();
        let a = materialize_scratch(tmp.path(), Uuid::now_v7()).unwrap();
        let config = a.host_dir.join(".git/config");
        let pristine = fs::read(&config).unwrap();
        fs::write(config, b"invalid git config").unwrap();
        fs::write(a.host_dir.join("answer.txt"), "done\n").unwrap();

        let b = materialize_scratch(tmp.path(), Uuid::now_v7()).unwrap();
        assert_eq!(a.base_commit, b.base_commit);
        assert_eq!(fs::read(b.host_dir.join(".git/config")).unwrap(), pristine);
        assert!(!b.host_dir.join("answer.txt").exists());
        for (ws, expected) in [(&a, true), (&b, false)] {
            let root = ws.host_dir.parent().unwrap();
            assert_eq!(
                fs::read(root.join(crate::BASELINE_DIR).join("config")).unwrap(),
                pristine
            );
            match collect_diff(root, ws.base_commit.as_deref(), &DiffCaps::default()) {
                CollectionOutcome::Diff(diff) => {
                    assert_eq!(diff.patch.contains("+done"), expected);
                    assert_eq!(diff.patch.is_empty(), !expected);
                }
                CollectionOutcome::Missing { reason } => panic!("{reason:?}"),
            }
        }
    }
}
