//! Run History window showing recent Freefall tasks, modes, outcomes, and steps.

use gtk4::prelude::*;
use gtk4::{Application, Box as GtkBox, Button, Label, Orientation, ScrolledWindow, Separator, Window};

use crate::history::HistoryStore;
use crate::share;

pub fn open_history_window(app: &Application) {
    let win = Window::builder()
        .application(app)
        .title("Freefall — History")
        .default_width(520)
        .default_height(440)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);

    let header = GtkBox::new(Orientation::Horizontal, 8);
    let title = Label::new(Some("Recent runs"));
    title.add_css_class("ff-header-title");
    title.set_halign(gtk4::Align::Start);
    title.set_hexpand(true);

    let clear_btn = Button::with_label("Clear history");
    header.append(&title);
    header.append(&clear_btn);
    root.append(&header);

    let list_box = GtkBox::new(Orientation::Vertical, 8);
    populate_history(&list_box);

    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    root.append(&scroll);

    let list_clone = list_box.clone();
    clear_btn.connect_clicked(move |_| {
        let _ = HistoryStore::default_store().clear();
        populate_history(&list_clone);
    });

    win.set_child(Some(&root));
    win.present();
}

fn populate_history(container: &GtkBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
    let items = HistoryStore::default_store().load();
    if items.is_empty() {
        let empty = Label::new(Some("No runs recorded yet."));
        empty.add_css_class("ff-caption");
        empty.set_margin_top(24);
        container.append(&empty);
        return;
    }
    for item in items {
        let card = GtkBox::new(Orientation::Vertical, 4);
        card.add_css_class("ff-card");

        let top = GtkBox::new(Orientation::Horizontal, 8);
        let req = Label::new(Some(&item.request));
        req.set_halign(gtk4::Align::Start);
        req.set_hexpand(true);
        req.set_wrap(true);

        let badge = Label::new(Some(&format!("{} · {}", item.mode, item.status)));
        badge.add_css_class("ff-caption");

        let share_btn = Button::with_label("Share card");
        let share_status = Label::new(None);
        share_status.add_css_class("ff-caption");
        share_status.set_halign(gtk4::Align::Start);
        share_status.set_visible(false);
        {
            let item_c = item.clone();
            let st_c = share_status.clone();
            share_btn.connect_clicked(move |_| match share::share_run(&item_c, true) {
                Ok(res) => {
                    let clip = if res.clipboard_backend.is_some() {
                        " & copied to clipboard"
                    } else {
                        ""
                    };
                    st_c.set_text(&format!("Saved to {}{}", res.path.display(), clip));
                    st_c.set_visible(true);
                }
                Err(e) => {
                    st_c.set_text(&format!("Share failed: {e}"));
                    st_c.set_visible(true);
                }
            });
        }

        top.append(&req);
        top.append(&badge);
        top.append(&share_btn);
        card.append(&top);
        card.append(&share_status);

        if !item.summary.is_empty() {
            let sum = Label::new(Some(&item.summary));
            sum.add_css_class("ff-caption");
            sum.set_halign(gtk4::Align::Start);
            sum.set_wrap(true);
            card.append(&sum);
        }
        if !item.steps.is_empty() {
            card.append(&Separator::new(Orientation::Horizontal));
            for step in item.steps.iter().take(6) {
                let sl = Label::new(Some(step));
                sl.add_css_class("ff-mono");
                sl.set_halign(gtk4::Align::Start);
                sl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                card.append(&sl);
            }
        }
        container.append(&card);
    }
}
