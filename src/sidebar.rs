//! Vertical tab rail: the tabs of the `TabView` as a list down the left side.
//!
//! The `TabView` stays the source of truth (order, selection, closing); this only shows its
//! `pages()` model, so the tab manager does not know the rail exists.

use crate::i18n::tr;
use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

/// One row: favicon (or spinner while loading), title, audio indicator and close button.
fn build_row(view: &adw::TabView, item: &gtk::ListItem) {
    let icon = gtk::Image::builder().pixel_size(16).icon_name("web-browser-symbolic").build();
    let spinner = gtk::Spinner::new();
    let lead = gtk::Stack::builder().css_classes(["cetro-tab-lead"]).build();
    lead.add_named(&icon, Some("icon"));
    lead.add_named(&spinner, Some("loading"));

    let title = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .build();
    let indicator = gtk::Image::builder().pixel_size(14).visible(false).css_classes(["cetro-tab-indicator"]).build();
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .css_classes(["flat", "circular", "cetro-tab-close"])
        .valign(gtk::Align::Center)
        .tooltip_text(tr("Close tab"))
        .build();
    let dot = gtk::Box::builder().css_classes(["cetro-tab-attention"]).valign(gtk::Align::Center).visible(false).build();

    let row = gtk::Box::builder().spacing(10).css_classes(["cetro-tab"]).build();
    for w in [lead.upcast_ref::<gtk::Widget>(), title.upcast_ref(), dot.upcast_ref(), indicator.upcast_ref(), close.upcast_ref()] {
        row.append(w);
    }
    item.set_child(Some(&row));

    // Middle click closes, as in every other browser.
    let middle = gtk::GestureClick::builder().button(2).build();
    let (weak_item, view_m) = (item.downgrade(), view.clone());
    middle.connect_pressed(move |_, _, _, _| {
        if let Some(page) = weak_item.upgrade().and_then(|i| i.item()).and_downcast::<adw::TabPage>() {
            view_m.close_page(&page);
        }
    });
    row.add_controller(middle);

    let (weak_item, view_c) = (item.downgrade(), view.clone());
    close.connect_clicked(move |_| {
        if let Some(page) = weak_item.upgrade().and_then(|i| i.item()).and_downcast::<adw::TabPage>() {
            view_c.close_page(&page);
        }
    });

    // Bindings follow the page the row currently shows (rows are recycled).
    let bindings: Rc<RefCell<Vec<glib::Binding>>> = Default::default();
    item.connect_item_notify(move |item| {
        for b in bindings.borrow_mut().drain(..) {
            b.unbind();
        }
        let Some(page) = item.item().and_downcast::<adw::TabPage>() else { return };
        let mut made = bindings.borrow_mut();
        made.push(page.bind_property("title", &title, "label").sync_create().build());
        made.push(page.bind_property("title", &row, "tooltip-text").sync_create().build());
        made.push(
            page.bind_property("icon", &icon, "gicon")
                .transform_to(|_, icon: Option<gtk::gio::Icon>| {
                    Some(icon.unwrap_or_else(|| gtk::gio::ThemedIcon::new("web-browser-symbolic").upcast()))
                })
                .sync_create()
                .build(),
        );
        made.push(
            page.bind_property("loading", &lead, "visible-child-name")
                .transform_to(|_, loading: bool| Some(if loading { "loading" } else { "icon" }))
                .sync_create()
                .build(),
        );
        made.push(page.bind_property("loading", &spinner, "spinning").sync_create().build());
        made.push(page.bind_property("indicator-icon", &indicator, "gicon").sync_create().build());
        made.push(
            page.bind_property("indicator-icon", &indicator, "visible")
                .transform_to(|_, icon: Option<gtk::gio::Icon>| Some(icon.is_some()))
                .sync_create()
                .build(),
        );
        made.push(page.bind_property("needs-attention", &dot, "visible").sync_create().build());
    });
}

/// The rail: header with the mark, the tab list and the "new tab" row.
pub fn build(view: &adw::TabView) -> gtk::Widget {
    let factory = gtk::SignalListItemFactory::new();
    let v = view.clone();
    factory.connect_setup(move |_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
            build_row(&v, item);
        }
    });

    let list = gtk::ListView::builder()
        .model(&view.pages())
        .factory(&factory)
        .css_classes(["cetro-tabs"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();

    let new_tab = gtk::Button::builder()
        .css_classes(["flat", "cetro-new-tab"])
        .action_name("win.new-tab")
        .tooltip_text(tr("New tab (Ctrl+T)"))
        .build();
    let content = gtk::Box::builder().spacing(10).build();
    content.append(&gtk::Image::from_icon_name("list-add-symbolic"));
    content.append(&gtk::Label::builder().label(tr("New tab")).xalign(0.0).hexpand(true).build());
    new_tab.set_child(Some(&content));

    let brand = gtk::Box::builder().spacing(8).css_classes(["cetro-rail-brand"]).build();
    brand.append(&crate::theme::mark(22));
    brand.append(&gtk::Label::builder().label("CETRO").css_classes(["cetro-rail-name"]).build());

    // The rail has its own header: window buttons on the left side of the layout (close, on many
    // desktops) belong above it, not in the middle of the window. The page header keeps the right.
    let header = adw::HeaderBar::builder()
        .show_end_title_buttons(false)
        .title_widget(&brand)
        .css_classes(["cetro-chrome"])
        .build();
    let rail = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["cetro-rail"]).build();
    rail.append(&new_tab);
    rail.append(&scroller);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&rail));
    toolbar.add_css_class("cetro-rail-frame");
    toolbar.upcast()
}
