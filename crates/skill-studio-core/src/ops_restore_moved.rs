//! Restore a skill left in an older desktop release's move-aside directory.

use std::path::{Path, PathBuf};

use crate::events::{EventDraft, EventKind, EventStatus};
use crate::harness::DisabledBy;
use crate::identity::{DeploymentId, EventId, LifecycleOwnerKind, RootScope, MOVE_ASIDE_DIR_NAME};
use crate::ops::{Operation, Outcome};
use crate::ports::{confine, ExclusiveGuard, FileKind, MutationSession};
use crate::{CoreError, ErrorCode, OpContext, Runtime};

/// Revalidates the selected copy under the write lease before moving it back
/// to the agent's skill root. Registry-owned copies must keep their saved paths.
pub fn restore_moved_deployment(
    rt: &Runtime,
    ctx: &OpContext,
    id: &DeploymentId,
) -> Result<PathBuf, CoreError> {
    rt.run(Operation::TurnOnForAgent, ctx, || move_back(rt, ctx, id))
        .map(|moved| moved.path)
}

struct MovedBack {
    event_id: EventId,
    path: PathBuf,
}

impl Outcome for MovedBack {
    fn event_id(&self) -> Option<EventId> {
        Some(self.event_id.clone())
    }
}

fn move_back(rt: &Runtime, ctx: &OpContext, id: &DeploymentId) -> Result<MovedBack, CoreError> {
    let mut session = MutationSession::begin_for_deployment(rt, ctx, id)?;
    let copy = session.resolve_exact(id)?;
    let source = copy.path.clone();
    if copy.disabled_by != Some(DisabledBy::StudioMoved) {
        return Err(CoreError::new(
            ErrorCode::StaleProposal,
            "The moved copy changed; refresh and try again",
        )
        .at(&source));
    }
    if copy.owner_kind == LifecycleOwnerKind::Copy {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "The fork registry tracks this copy. Restore it by hand to keep its saved path current.",
        )
        .at(&source));
    }
    let holding_dir = source
        .parent()
        .filter(|dir| dir.ends_with(MOVE_ASIDE_DIR_NAME));
    let destination = holding_dir
        .and_then(Path::parent)
        .zip(source.file_name())
        .map(|(root, folder)| root.join(folder))
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::StaleProposal,
                format!("The selected copy is outside {MOVE_ASIDE_DIR_NAME}"),
            )
            .at(&source)
        })?;
    let event_id = rt.ports.ids.next_event_id();
    let name = id.skill_name().ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("Invalid copy id: {}", id.as_str()),
        )
    })?;
    let project_path = match &copy.root.scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.clone()),
    };
    let draft = EventDraft {
        kind: EventKind::MoveAsideRestore,
        skill: name,
        harness: copy.harness.clone(),
        scope: Some(crate::ops::scope_label(&copy.root.scope).to_owned()),
        project_path,
        payload: serde_json::json!({ "deployment_id": id, "from": &source, "to": destination }),
        inverse: None,
        backup_dir: None,
    };
    session.store.record(&session.guard, &event_id, &draft)?;
    let result = restore_path(rt, &session.guard, &source, &destination);
    let status = if result.is_ok() {
        EventStatus::Done
    } else {
        EventStatus::Failed
    };
    session
        .store
        .finish(&session.guard, &event_id, status, None)?;
    result?;
    session.finish(rt, ctx);
    Ok(MovedBack {
        event_id,
        path: destination,
    })
}

fn restore_path(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    source: &Path,
    destination: &Path,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let from = confine(&rt.scope, fs, source)?;
    let to = confine(&rt.scope, fs, destination)?;
    match fs.symlink_metadata(destination) {
        Ok(_) => {
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                format!("{} already exists", destination.display()),
            )
            .at(destination))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(CoreError::io(destination, error)),
    }
    if fs
        .symlink_metadata(source)
        .map_err(|e| CoreError::io(source, e))?
        .kind
        == FileKind::Symlink
    {
        let link = fs.read_link(source).map_err(|e| CoreError::io(source, e))?;
        if link.is_relative() {
            // Move-aside stored an extra ../ to keep this link pointing to the same folder.
            let adjusted = link.strip_prefix("..").unwrap_or(&link);
            // The saved link may be dangling. Confine its new directory entry without opening its target.
            let root = crate::fsops::Root::open(fs, to.root().to_owned()).map_err(|error| {
                CoreError::new(ErrorCode::Io, error.to_string()).at(destination)
            })?;
            let path = root.confine(to.in_root()).map_err(|error| {
                CoreError::new(ErrorCode::InvalidRequest, error.to_string()).at(destination)
            })?;
            root.writer()
                .fsops_symlink(adjusted, &path)
                .map_err(|error| CoreError::io(destination, error))?;
            if let Err(error) = fs.remove_file(guard, &from) {
                fs.remove_file(guard, &to)
                    .map_err(|e| CoreError::io(destination, e))?;
                return Err(CoreError::io(source, error));
            }
            return Ok(());
        }
    }
    fs.rename(guard, &from, &to)
        .map_err(|e| CoreError::io(source, e))
}
