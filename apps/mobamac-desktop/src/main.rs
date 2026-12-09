mod chrome;
mod cursor;
mod dialogs;
mod ime;
mod layout;
mod pane;
mod remote;
mod sidebar;
mod surface;
mod toast;
mod viewport;

use chrome::{Transition, entrance, tint};
use dialogs::Dialog;
use gpui::{prelude::*, *};
use gpui_component::Root;
use layout::Layout;
use mobamac_ssh::engine;
use mobamac_store::{Session as Profile, Store};
use pane::Pane;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

actions!(
    mobamac,
    [
        SendTab,
        SendBackTab,
        NewTab,
        ClosePane,
        SplitRight,
        SplitDown,
        Search,
        Quit,
        First,
        Second,
        Third,
        Fourth,
        Fifth,
        Sixth,
        Seventh,
        Eighth,
        Ninth,
        CancelDialog
    ]
);
struct Tab {
    opened: Instant,
    highlight: Transition,
    layout: Layout,
    focused: EntityId,
}
struct Slot {
    highlight: Transition,
    pane: Entity<Pane>,
    host: String,
    remote: Option<remote::Remote>,
    _focus: Subscription,
    _copy: Subscription,
    remote_events: Option<Task<()>>,
}
struct Workspace {
    tabs: Vec<Tab>,
    selected: usize,
    slots: HashMap<EntityId, Slot>,
    store: Option<Store>,
    profiles: Vec<Profile>,
    profile_revision: u64,
    collapsed: HashSet<String>,
    sidebar_visible: bool,
    sidebar_view: Entity<sidebar::Sidebar>,
    sidebar_slide: Transition,
    sessions_folded: bool,
    message: String,
    toast: Entity<toast::Toast>,
    dialog: Option<Dialog>,
    file_menu: Option<sidebar::FileMenu>,
    queued: VecDeque<dialogs::Request>,
}
fn row() -> Div {
    div().flex().items_center().gap_1().text_xs()
}
fn button(
    label: &'static str,
    cx: &Context<Workspace>,
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Stateful<Div> {
    div()
        .id(label)
        .flex_shrink_0()
        .cursor_pointer()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(0x394453))
        .bg(rgb(0x272f3b))
        .px(px(6.))
        .py(px(2.))
        .hover(|d| d.bg(rgb(0x38475a)))
        .child(label)
        .on_click(cx.listener(move |v, _, w, c| {
            c.stop_propagation();
            f(v, w, c);
            c.notify()
        }))
}

impl Workspace {
    fn new(store: Option<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspace = cx.entity();
        let sidebar_view = cx.new(|c| sidebar::Sidebar::new(workspace, c));
        let mut v = Self {
            tabs: vec![],
            selected: 0,
            slots: HashMap::new(),
            profiles: vec![],
            profile_revision: 0,
            store,
            collapsed: HashSet::new(),
            sidebar_visible: true,
            sidebar_view,
            sidebar_slide: Transition::settled(true),
            sessions_folded: false,
            message: String::new(),
            toast: cx.new(|cx| toast::Toast::new(window, cx)),
            dialog: None,
            file_menu: None,
            queued: VecDeque::new(),
        };
        v.reload(cx);
        v.local(None, window, cx);
        v
    }
    fn store_task<T: Send + 'static>(
        &self,
        c: &Context<Self>,
        operation: impl FnOnce(Store) -> anyhow::Result<T> + Send + 'static,
    ) -> Task<anyhow::Result<T>> {
        let store = self.store.clone();
        c.background_executor().spawn(async move {
            operation(store.ok_or_else(|| anyhow::anyhow!("无法访问配置目录"))?)
        })
    }
    fn reload(&mut self, c: &mut Context<Self>) {
        self.profile_revision += 1;
        let revision = self.profile_revision;
        let task = self.store_task(c, |s| {
            let mut profiles = s.list()?;
            profiles.sort_by(|a, b| (&a.group, &a.name).cmp(&(&b.group, &b.name)));
            Ok(profiles)
        });
        c.spawn(async move |weak, c| {
            let result = task.await;
            let _ = weak.update(c, |v, c| {
                if v.profile_revision == revision {
                    match result {
                        Ok(profiles) => v.profiles = profiles,
                        Err(e) => v.announce(e.to_string(), c),
                    }
                    c.notify()
                }
            });
        })
        .detach();
    }
    fn update_profiles(
        &self,
        c: &mut Context<Self>,
        operation: impl FnOnce(Store) -> anyhow::Result<String> + Send + 'static,
    ) {
        let task = self.store_task(c, operation);
        c.spawn(async move |weak, c| {
            let result = task.await;
            let _ = weak.update(c, |v, c| {
                match result {
                    Ok(message) => {
                        v.announce(message, c);
                        v.reload(c);
                    }
                    Err(e) => v.announce(e.to_string(), c),
                }
                c.notify();
            });
        })
        .detach();
    }
    fn announce(&mut self, message: String, c: &mut Context<Self>) {
        self.message.clone_from(&message);
        self.toast.update(c, |toast, c| toast.show(message, c));
        c.notify();
    }

    fn active(&self) -> Option<EntityId> {
        self.tabs.get(self.selected).map(|t| t.focused)
    }
    fn local(&mut self, axis: Option<Axis>, w: &mut Window, c: &mut Context<Self>) {
        match Pane::open(c) {
            Ok(p) => self.install(p, "Local zsh".into(), None, axis, w, c),
            Err(e) => self.announce(e.to_string(), c),
        }
    }
    fn install(
        &mut self,
        p: Entity<Pane>,
        host: String,
        remote: Option<remote::Remote>,
        axis: Option<Axis>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let id = p.entity_id();
        let focus = p.read(c).focus.clone();
        let sub = c.on_focus(&focus, w, move |v, _, c| v.activate_pane(id, c));
        let copied = c.subscribe(&p, |v, _, _: &pane::Copied, c| {
            v.announce("已复制".into(), c)
        });
        self.monitor(false);
        self.slots.insert(
            id,
            Slot {
                highlight: Transition::settled(false),
                pane: p,
                host,
                remote,
                _focus: sub,
                _copy: copied,
                remote_events: None,
            },
        );
        if let (Some(axis), Some(tab)) = (axis, self.tabs.get_mut(self.selected)) {
            tab.layout.replace(
                tab.focused,
                Layout::Split {
                    id,
                    axis,
                    left: Box::new(Layout::Leaf(tab.focused)),
                    right: Box::new(Layout::Leaf(id)),
                },
            );
            tab.focused = id;
        } else {
            self.tabs.push(Tab {
                opened: Instant::now(),
                highlight: Transition::settled(false),
                layout: Layout::Leaf(id),
                focused: id,
            });
            self.selected = self.tabs.len() - 1;
        }
        w.focus(&focus);
        self.monitor(true);
        c.notify();
    }
    fn split_active(&mut self, axis: Axis, w: &mut Window, c: &mut Context<Self>) {
        if let Some(r) = self.active().and_then(|id| self.remote(id)) {
            self.connect(r.profile.clone(), Some(axis), w, c);
        } else {
            self.local(Some(axis), w, c);
        }
    }

    fn reconnect(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if let Some(id) = self.active()
            && let Some(remote) = self.remote(id)
        {
            self.connect(remote.profile.clone(), Some(Axis::Horizontal), w, c);
            self.close_pane(id, w, c);
        }
    }

    fn toolbar(&self, c: &Context<Self>) -> Div {
        let divider = || div().mx_1().w(px(1.)).h(px(16.)).bg(rgb(0x404954));
        row()
            .px_2()
            .h(px(34.))
            .flex_shrink_0()
            .bg(rgb(0x202630))
            .border_b_1()
            .border_color(rgb(0x2b3340))
            .child(button("+ 新建会话", c, |v, w, c| v.edit(None, w, c)))
            .child(button("导入 SSH", c, |v, _, c| {
                v.update_profiles(c, |s| Ok(format!("已导入 {} 个会话", s.import_default()?)))
            }))
            .child(button("⌘O 快速连接", c, |v, w, c| v.search(w, c)))
            .child(divider())
            .child(button("◫ 垂直分屏", c, |v, w, c| {
                v.split_active(Axis::Horizontal, w, c)
            }))
            .child(button("⊟ 水平分屏", c, |v, w, c| {
                v.split_active(Axis::Vertical, w, c)
            }))
            .child(divider())
            .child(button("清屏", c, |v, w, c| {
                if let Some(id) = v.active() {
                    v.slots[&id].pane.update(c, |p, c| {
                        p.terminal.lock().unwrap().clear();
                        w.focus(&p.focus);
                        c.notify();
                    });
                }
            }))
            .child(if self.active().and_then(|id| self.remote(id)).is_some() {
                button("重连", c, |v, w, c| v.reconnect(w, c)).into_any_element()
            } else {
                div()
                    .px_2()
                    .text_color(rgb(0x788390))
                    .child("重连")
                    .into_any_element()
            })
    }

    fn monitor(&self, on: bool) {
        if let Some(r) = self
            .active()
            .and_then(|id| self.slots.get(&id))
            .and_then(|s| s.remote.as_ref())
        {
            r.session.send(engine::Command::Monitor(on));
        }
    }
    fn activate_pane(&mut self, id: EntityId, c: &mut Context<Self>) {
        if self.active() != Some(id) && self.slots.contains_key(&id) {
            self.monitor(false);
            self.tabs[self.selected].focused = id;
            self.monitor(true);
            c.notify()
        }
    }
    fn select(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        self.monitor(false);
        self.selected = i;
        let id = self.tabs[i].focused;
        w.focus(&self.slots[&id].pane.read(c).focus);
        self.monitor(true);
        c.notify();
    }
    fn close_pane(&mut self, id: EntityId, w: &mut Window, c: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.selected) else {
            return;
        };
        if let Some(tree) = tab.layout.clone().remove(id) {
            tab.layout = tree;
            if tab.focused == id {
                tab.focused = tab.layout.first()
            }
        } else {
            self.tabs.remove(self.selected);
        }
        self.slots.remove(&id);
        self.after_close(w, c)
    }
    fn close_tab(&mut self, index: usize, w: &mut Window, c: &mut Context<Self>) {
        let tab = self.tabs.remove(index);
        fn release(node: Layout, slots: &mut HashMap<EntityId, Slot>) {
            match node {
                Layout::Leaf(id) => {
                    slots.remove(&id);
                }
                Layout::Split { left, right, .. } => {
                    release(*left, slots);
                    release(*right, slots);
                }
            }
        }
        release(tab.layout, &mut self.slots);
        if index < self.selected {
            self.selected -= 1
        }
        self.after_close(w, c)
    }
    fn after_close(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.tabs.is_empty() {
            w.remove_window()
        } else {
            self.select(self.selected.min(self.tabs.len() - 1), w, c)
        }
    }
}
impl Render for Workspace {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        let mut base = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(12.))
            .bg(rgb(0x14181f))
            .text_color(rgb(0xe0e7ec));
        base = base.on_action(c.listener(|v, _: &CancelDialog, w, c| v.dismiss(w, c)));
        macro_rules! action {
            ($a:ty,$f:expr) => {
                base = base.on_action(c.listener(|v, _: &$a, w, c| {
                    if v.dialog.is_some() {
                        return;
                    }
                    v.close_file_menu(w, c);
                    ($f)(v, w, c);
                    c.notify()
                }));
            };
        }
        action!(NewTab, |v: &mut Self, w, c| v.local(None, w, c));
        action!(Search, |v: &mut Self, w, c| v.search(w, c));
        action!(SplitRight, |v: &mut Self, w, c| v.split_active(
            Axis::Horizontal,
            w,
            c
        ));
        action!(SplitDown, |v: &mut Self, w, c| v.split_active(
            Axis::Vertical,
            w,
            c
        ));
        action!(
            ClosePane,
            |v: &mut Self, w, c| if let Some(id) = v.active() {
                v.close_pane(id, w, c)
            }
        );
        macro_rules! jump {($($a:ty=>$n:expr),*)=>{$(action!($a,|v:&mut Self,w,c|v.select($n,w,c));)*}}
        jump!(First=>0,Second=>1,Third=>2,Fourth=>3,Fifth=>4,Sixth=>5,Seventh=>6,Eighth=>7,Ninth=>8);
        let mut bar = row()
            .id("tabs")
            .overflow_x_scroll()
            .pl(px(84.))
            .h(px(36.))
            .flex_shrink_0()
            .bg(rgb(0x1b2028))
            .window_control_area(WindowControlArea::Drag)
            .child(button("◧", c, |v, _, _| {
                v.sidebar_visible = !v.sidebar_visible;
                v.sidebar_slide.set(v.sidebar_visible);
            }));
        let focused = self.active();
        for (id, slot) in &mut self.slots {
            slot.highlight.set(Some(*id) == focused);
        }
        for (i, t) in self.tabs.iter_mut().enumerate() {
            t.highlight.set(i == self.selected);
        }
        let sidebar = self.sidebar_slide.value(w);
        for (i, t) in self.tabs.iter().enumerate() {
            let highlight = t.highlight.value(w);
            let entry = entrance(t.opened, 160, w);
            bar = bar.child(
                row()
                    .id(("tab", i))
                    .px_2()
                    .h(px(31.))
                    .rounded_t_md()
                    .border_t_2()
                    .border_color(tint(0x232a34, 0x3b82f6, highlight))
                    .bg(tint(0x222832, 0x2a3240, highlight))
                    .relative()
                    .top(px(3. * (1. - entry)))
                    .opacity(entry)
                    .cursor_pointer()
                    .when_else(
                        t.layout.any_pane(&|id| {
                            self.remote(id).is_some_and(remote::Remote::connecting)
                        }),
                        |tab| tab.child(chrome::SpinnerIcon::new("tab-spinner")),
                        |tab| {
                            tab.child(div().size(px(6.)).rounded_full().bg(rgb(
                                if self.remote(t.focused).is_some_and(|r| r.disconnected) {
                                    0xee796e
                                } else {
                                    0x78bc96
                                },
                            )))
                        },
                    )
                    .child(self.slots[&t.focused].host.clone())
                    .child(button("×", c, move |v, w, c| v.close_tab(i, w, c)))
                    .on_click(c.listener(move |v, _, w, c| v.select(i, w, c))),
            );
        }
        base.child(bar.child(button("+", c, |v, w, c| v.local(None, w, c))))
            .child(self.toolbar(c))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar > 0., |d| {
                        d.child(
                            div()
                                .w(px(280. * sidebar))
                                .flex_shrink_0()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(280.))
                                        .h_full()
                                        .child(
                                            AnyView::from(self.sidebar_view.clone())
                                                .cached(StyleRefinement::default().size_full()),
                                        )
                                        .relative()
                                        .left(px(-8. * (1. - sidebar)))
                                        .opacity(sidebar),
                                ),
                        )
                    })
                    .child(
                        div().flex_1().min_w_0().children(
                            self.tabs
                                .get(self.selected)
                                .map(|t| t.layout.render(self, false, w, c)),
                        ),
                    ),
            )
            .child(self.status_bar(c))
            .child(self.toast.clone())
            .children(self.render_file_menu(w, c))
            .when_some(self.dialog.as_ref(), |d, dialog| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(Rgba {
                            a: 0.60 * entrance(dialog.opened, 140, w),
                            ..rgb(0x060b10)
                        })
                        .child(self.render_dialog(w, c)),
                )
            })
    }
}
fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", SendTab, Some("MobaTerminal")),
        KeyBinding::new("shift-tab", SendBackTab, Some("MobaTerminal")),
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", ClosePane, None),
        KeyBinding::new("cmd-d", SplitRight, None),
        KeyBinding::new("cmd-shift-d", SplitDown, None),
        KeyBinding::new("cmd-o", Search, None),
        KeyBinding::new("escape", CancelDialog, Some("MobaDialog")),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-1", First, None),
        KeyBinding::new("cmd-2", Second, None),
        KeyBinding::new("cmd-3", Third, None),
        KeyBinding::new("cmd-4", Fourth, None),
        KeyBinding::new("cmd-5", Fifth, None),
        KeyBinding::new("cmd-6", Sixth, None),
        KeyBinding::new("cmd-7", Seventh, None),
        KeyBinding::new("cmd-8", Eighth, None),
        KeyBinding::new("cmd-9", Ninth, None),
    ]);
}
fn main() {
    let store = Store::open_default().ok();
    Application::new().run(move |cx| {
        gpui_component::init(cx);
        gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, c| c.quit());
        cx.on_window_closed(|c| {
            if c.windows().is_empty() {
                c.quit()
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1200.), px(760.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("MobaMac".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            ..Default::default()
        };
        cx.open_window(options, move |w, c| {
            let view = c.new(|c| Workspace::new(store, w, c));
            c.new(|c| Root::new(view, w, c))
        })
        .expect("无法打开 MobaMac 窗口");
        cx.activate(true);
    })
}
#[cfg(test)]
mod workspace_tests;
