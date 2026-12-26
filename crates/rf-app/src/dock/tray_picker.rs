//! A single live chooser in the dock process. Dragging and the picker share the same order file.

use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};
use super::{Dest, StableId, TrayState, after_change, picture_of, rules, save_order};
use crate::{settings_view::switch, t, theme};

struct OpenPicker(WindowHandle<Picker>);
impl Global for OpenPicker {}

struct Picker {
    focus: FocusHandle,
    _changes: Subscription,
}

pub(crate) fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenPicker>().map(|p| p.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(480.), px(560.)), cx)),
        window_min_size: Some(size(px(360.), px(260.))),
        ..rf_ui::title_bar::window_options()
    };
    match cx.open_window_sync(options, |window, cx| {
        window.set_window_title(t!("Her zaman gösterilecek simgeleri seç"));
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let changes = cx.observe_global::<TrayState>(|_, cx| cx.notify());
            Picker { focus, _changes: changes }
        })
    }) {
        Ok(handle) => cx.set_global(OpenPicker(handle)),
        Err(e) => log::warn!("dock tray picker: {e:#}"),
    }
}

fn choose(id: &StableId, on: bool, cx: &mut App) {
    // Resolve again by identity: a program may have exited or changed its tip during the click.
    let changed = cx.update_global::<TrayState, _>(|st, _| {
        if !st.order.set_always_shown(&st.ids, id, on) {
            return false;
        }
        st.rearrange();
        st.follow_ring();
        true
    });
    if changed {
        save_order(cx);
        after_change(cx);
    }
}

fn toggle_alerts(_: &mut Window, cx: &mut App) {
    crate::settings::update(cx, |s| s.dock_tray_alerts = !s.dock_tray_alerts);
    let settings = cx.global::<crate::settings::Settings>();
    super::super::control::tell_main_app(settings);
    super::apply_alerts(settings.dock_tray_alerts, cx);
    super::super::notif_state::sync(cx);
}

fn toggle_all(_: &mut Window, cx: &mut App) {
    crate::settings::update(cx, |s| s.dock_tray_all_icons = !s.dock_tray_all_icons);
    let settings = cx.global::<crate::settings::Settings>();
    super::super::control::tell_main_app(settings);
    super::apply_all_icons(settings.dock_tray_all_icons, cx);
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::Palette::for_window(window);
        let heading = t!("Her zaman gösterilecek simgeleri seç");
        let root = v_flex().size_full().bg(p.card_bg).text_color(p.text).text_sm()
            .track_focus(&self.focus)
            .on_key_down(|ev, window, _| {
                if ev.keystroke.key == "escape" { window.remove_window(); }
            })
            .child(p.title_bar(theme::TITLEBAR_H, div().text_color(p.text_secondary).child(heading)));
        let Some(st) = cx.try_global::<TrayState>().filter(|s| !s.icons().is_empty()) else {
            return root.child(div().p_5().text_color(p.text_secondary).child(t!("Şu anda kullanılabilir tepsi simgesi yok.")));
        };
        let all = st.all_icons;
        let hint = if all {
            t!("Tüm simgeler gösteriliyor. Tek tek seçimlerinizi uygulamak için bu seçeneği kapatın.")
        } else {
            t!("Seçilen simgeler sağ adada kalır. Diğer simgeler için ^ düğmesini kullanın.")
        };
        let header = v_flex().flex_shrink_0().p_4().gap_2().border_b_1().border_color(p.divider)
            .child(h_flex().items_center().gap_2()
                .child(div().flex_1().child(t!("Tepsi simgelerinin tümü adada")))
                .child(switch("tray-picker-all", &p, all, toggle_all)))
            .child(h_flex().items_center().gap_2()
                .child(div().flex_1().child(t!("Bildirimli simgeleri geçici olarak göster")))
                .child(switch("tray-picker-alerts", &p, st.alerts.enabled, toggle_alerts)))
            .child(div().text_color(p.text_secondary).text_size(px(12.)).child(hint));

        let pal = super::super::panel::palette(cx);
        let mut rows = v_flex().gap_1().p_2();
        // Keep rows in place while toggling, even when the strip order changes.
        let permanent = st.placed_layout();
        let mut seen = std::collections::HashSet::new();
        for (i, icon) in st.icons().iter().enumerate() {
            if !seen.insert(&icon.id) { continue; }
            let id = icon.id.clone();
            let on = if all { st.order.place_of(&id) == Dest::Strip } else { permanent.visible.contains(&i) };
            let tip = rules::clean(&icon.tip).replace(['\r', '\n'], " ");
            let program = st.snap.as_ref().and_then(|s| s.programs.get(&icon.key)).map_or("", |name| name.trim());
            let title = if !tip.is_empty() {
                tip
            } else if !program.is_empty() {
                program.to_string()
            } else {
                t!("Tepsi simgesi {n}").replace("{n}", &(i + 1).to_string())
            };
            let subtitle = !program.is_empty() && !title.eq_ignore_ascii_case(program);
            let label = v_flex().min_w_0().flex_1()
                .child(div().truncate().child(title))
                .when(subtitle, |d| d.child(div().truncate().text_size(px(12.)).text_color(p.text_secondary).child(program.to_string())));
            let picture = picture_of(st, i, 22., window.scale_factor(), pal, None);
            rows = rows.child(h_flex().id(("tray-choice", icon.key)).w_full().flex_shrink_0().items_center().px_3().gap_3()
                .h(px(54.)).rounded(px(6.)).bg(p.tile_bg).hover(|s| s.bg(p.tile_hover))
                .child(div().size(px(24.)).flex_shrink_0().flex().items_center().justify_center().child(picture))
                .child(label)
                .child(switch(("tray-visibility", icon.key), &p, on, move |_, cx| choose(&id, !on, cx))));
        }
        root.child(header).child(div().id("tray-picker-scroll").min_h_0().flex_1().w_full().overflow_y_scroll().child(rows))
    }
}
