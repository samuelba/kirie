//! Workspaces from `ext_workspace_v1`: which are active, and which screens each group of them is
//! on. On COSMIC a screen's active workspace is a capture source of its own, which the compositor
//! renders afresh, without the pointer, where a screen's capture may keep it.

use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

use super::State;
use super::cosmic::image_capture_source::zcosmic_workspace_image_capture_source_manager_v1::ZcosmicWorkspaceImageCaptureSourceManagerV1;
use crate::CaptureError;

#[derive(Debug, Default)]
pub(crate) struct Listing {
    workspaces: Vec<(ExtWorkspaceHandleV1, bool)>,
    groups: Vec<Group>,
    /// Whether the compositor has sent everything about the workspaces.
    done: bool,
}

#[derive(Debug)]
struct Group {
    handle: ExtWorkspaceGroupHandleV1,
    outputs: Vec<WlOutput>,
    /// The indices of its workspaces.
    workspaces: Vec<usize>,
}

impl Listing {
    /// Whether each workspace is active, by index.
    pub(crate) fn active(&self) -> Vec<bool> {
        self.workspaces.iter().map(|(_, active)| *active).collect()
    }

    pub(crate) fn index(&self, handle: &ExtWorkspaceHandleV1) -> Option<usize> {
        self.workspaces
            .iter()
            .position(|(known, _)| known == handle)
    }

    fn group(&mut self, handle: &ExtWorkspaceGroupHandleV1) -> Option<&mut Group> {
        self.groups.iter_mut().find(|group| &group.handle == handle)
    }

    /// The workspace `output` shows: the one active workspace of the group on that screen alone.
    fn shown(&self, output: &WlOutput) -> Option<&ExtWorkspaceHandleV1> {
        let group = self
            .groups
            .iter()
            .find(|group| group.outputs.as_slice() == std::slice::from_ref(output))?;
        let active = sole_active(&group.workspaces, &self.active())?;
        Some(&self.workspaces[active].0)
    }
}

/// Of `members`, the one that is active; none when not exactly one is.
fn sole_active(members: &[usize], active: &[bool]) -> Option<usize> {
    let mut found = members
        .iter()
        .copied()
        .filter(|&member| active.get(member).copied().unwrap_or(false));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// COSMIC's sources for the workspaces the screens show.
#[derive(Debug)]
pub(crate) struct Sources {
    workspaces: ExtWorkspaceManagerV1,
    manager: ZcosmicWorkspaceImageCaptureSourceManagerV1,
}

impl Sources {
    /// Learns the workspaces of the screens in `state`; `Unsupported` where the compositor
    /// offers no workspace sources.
    pub(crate) fn new(
        list: &GlobalList,
        handle: &QueueHandle<State>,
        state: &mut State,
        queue: &mut EventQueue<State>,
    ) -> Result<Self, CaptureError> {
        let manager: ZcosmicWorkspaceImageCaptureSourceManagerV1 = list
            .bind(handle, 1..=1, ())
            .map_err(|_| CaptureError::Unsupported)?;
        let Ok(workspaces) = list.bind::<ExtWorkspaceManagerV1, _, _>(handle, 1..=1, ()) else {
            manager.destroy();
            return Err(CaptureError::Unsupported);
        };
        let sources = Self {
            workspaces,
            manager,
        };
        if let Err(error) = queue.roundtrip(state) {
            sources.close(state);
            return Err(error.into());
        }
        Ok(sources)
    }

    /// A source for the workspace `output` shows, unless it is unclear which one that is.
    pub(crate) fn source(
        &self,
        state: &State,
        output: &WlOutput,
        handle: &QueueHandle<State>,
    ) -> Option<ExtImageCaptureSourceV1> {
        if !state.workspaces.done {
            return None;
        }
        let workspace = state.workspaces.shown(output)?;
        Some(self.manager.create_source(workspace, handle, ()))
    }

    pub(crate) fn close(self, state: &mut State) {
        self.manager.destroy();
        self.workspaces.stop();
        for group in std::mem::take(&mut state.workspaces.groups) {
            group.handle.destroy();
        }
        for (workspace, _) in std::mem::take(&mut state.workspaces.workspaces) {
            workspace.destroy();
        }
        state.workspaces.done = false;
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                state.workspaces.workspaces.push((workspace, false));
            }
            ext_workspace_manager_v1::Event::WorkspaceGroup { workspace_group } => {
                state.workspaces.groups.push(Group {
                    handle: workspace_group,
                    outputs: Vec::new(),
                    workspaces: Vec::new(),
                });
            }
            ext_workspace_manager_v1::Event::Done => state.workspaces.done = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let index = match &event {
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace }
            | ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                state.workspaces.index(workspace)
            }
            _ => None,
        };
        let Some(group) = state.workspaces.group(handle) else {
            return;
        };
        match event {
            ext_workspace_group_handle_v1::Event::OutputEnter { output } => {
                group.outputs.push(output);
            }
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => {
                group.outputs.retain(|known| known != &output);
            }
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { .. } => {
                group.workspaces.extend(index);
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { .. } => {
                group.workspaces.retain(|&known| Some(known) != index);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_workspace_handle_v1::Event::State {
            state: WEnum::Value(flags),
        } = event
            && let Some(index) = state.workspaces.index(handle)
        {
            state.workspaces.workspaces[index].1 =
                flags.contains(ext_workspace_handle_v1::State::Active);
        }
    }
}

delegate_noop!(State: ZcosmicWorkspaceImageCaptureSourceManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_one_active_member_is_shown() {
        assert_eq!(
            sole_active(&[0, 2, 3], &[false, false, true, false]),
            Some(2)
        );
    }

    #[test]
    fn an_active_workspace_of_another_group_is_not_shown() {
        assert_eq!(sole_active(&[0, 2, 3], &[false, true, false, false]), None);
    }

    #[test]
    fn no_active_member_shows_none() {
        assert_eq!(sole_active(&[1, 2], &[true, false, false]), None);
        assert_eq!(sole_active(&[], &[true]), None);
    }

    #[test]
    fn two_active_members_show_none() {
        assert_eq!(sole_active(&[0, 1], &[true, true]), None);
    }

    #[test]
    fn a_member_beyond_the_workspaces_is_not_active() {
        assert_eq!(sole_active(&[5], &[true]), None);
    }
}
