use super::*;
use gpui_component::resizable::{ResizablePanelGroup, resizable_panel};

#[derive(Clone)]
pub enum Layout {
    Leaf(EntityId),
    Split {
        id: EntityId,
        axis: Axis,
        left: Box<Layout>,
        right: Box<Layout>,
    },
}

impl Layout {
    pub fn any_pane(&self, matches: &impl Fn(EntityId) -> bool) -> bool {
        match self {
            Self::Leaf(id) => matches(*id),
            Self::Split { left, right, .. } => left.any_pane(matches) || right.any_pane(matches),
        }
    }

    pub fn first(&self) -> EntityId {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { left, .. } => left.first(),
        }
    }
    pub fn replace(&mut self, old: EntityId, new: Self) -> bool {
        match self {
            Self::Leaf(id) if *id == old => {
                *self = new;
                true
            }
            Self::Split { left, right, .. } => {
                left.replace(old, new.clone()) || right.replace(old, new)
            }
            _ => false,
        }
    }
    pub fn remove(self, id: EntityId) -> Option<Self> {
        match self {
            Self::Leaf(p) => (id != p).then_some(Self::Leaf(p)),
            Self::Split {
                id: key,
                axis,
                left,
                right,
            } => match (left.remove(id), right.remove(id)) {
                (Some(a), Some(b)) => Some(Self::Split {
                    id: key,
                    axis,
                    left: Box::new(a),
                    right: Box::new(b),
                }),
                (a, b) => a.or(b),
            },
        }
    }
    pub fn render(
        &self,
        workspace: &Workspace,
        heads: bool,
        w: &Window,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        match self {
            Self::Split {
                id,
                axis,
                left,
                right,
            } => ResizablePanelGroup::new(("split", id.as_u64()))
                .axis(*axis)
                .child(resizable_panel().child(left.render(workspace, true, w, cx)))
                .child(resizable_panel().child(right.render(workspace, true, w, cx)))
                .into_any_element(),
            Self::Leaf(id) => {
                let id = *id;
                let slot = &workspace.slots[&id];
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .when(heads, |d| {
                        let highlight = slot.highlight.value(w);
                        d.child(
                            row()
                                .h(px(24.))
                                .px_2()
                                .bg(tint(0x232c34, 0x344851, highlight))
                                .child(div().flex_1().child(slot.host.clone()))
                                .child(button("×", cx, move |v, w, c| v.close_pane(id, w, c))),
                        )
                    })
                    .child(div().flex_1().min_h_0().child(slot.pane.clone()))
                    .into_any_element()
            }
        }
    }
}
