// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk::prelude::OrientableExt;
use relm4::actions::{RelmAction, RelmActionGroup};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::binding::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::*;

use crate::app::ActiveView;
use crate::app::SharedState;
use crate::app::ViewName;
use crate::app::adaptive;
use crate::app::components::albums::{
    album::{Album, AlbumInput, AlbumOutput},
    album_filter::AlbumFilter,
    album_sort::AlbumSort,
};

use crate::fl;

use fotema_core::PictureId;
use fotema_core::VisualId;
use fotema_core::people;
use fotema_core::thumbnailify::Thumbnailer;

use tracing::{error, info};

use std::rc::Rc;

const NARROW_EDGE_LENGTH: i32 = 50;
const WIDE_EDGE_LENGTH: i32 = 200;

relm4::new_action_group!(PersonActionGroup, "person");

// Rename a person
relm4::new_stateless_action!(RenameAction, PersonActionGroup, "rename");

// Merge a person into another person
relm4::new_stateless_action!(MergeAction, PersonActionGroup, "merge");

// Delete a person
relm4::new_stateless_action!(DeleteAction, PersonActionGroup, "delete");

#[derive(Debug)]
pub enum PersonAlbumInput {
    /// Album is visible
    Activate,

    // State has been updated
    Refresh,

    /// View album for a person
    View(people::Person),

    /// Adapt to layout
    Adapt(adaptive::Layout),

    /// Underlying album has scrolled
    ScrollOffset(f64),

    /// Picture selected in underlying album
    Selected(VisualId),

    /// Start rename person flow
    RenameDialog,

    /// Actually rename person
    Rename(String),

    /// Start merge person flow.
    MergeDialog,

    /// Actually merge person into another person.
    Merge(people::PersonId),

    /// Start delete person flow.
    DeleteDialog,

    /// Actually delete person.
    Delete,

    Sort(AlbumSort),
}

#[derive(Debug)]
pub enum PersonAlbumOutput {
    /// User has selected photo or video in grid view
    Selected(VisualId, AlbumFilter),

    /// Person deleted.
    Deleted,

    /// Person merged into another person and deleted.
    Merged,

    /// Person renamed.
    Renamed,
}

pub struct PersonAlbum {
    repo: people::Repository,
    person: Option<people::Person>,
    picture_ids: Vec<PictureId>,
    album: Controller<Album>,
    avatar: adw::Avatar,
    title: gtk::Label,
    active_view: ActiveView,
    edge_length: I32Binding,
}

#[relm4::component(pub)]
impl SimpleComponent for PersonAlbum {
    type Init = (SharedState, people::Repository, ActiveView, Rc<Thumbnailer>);
    type Input = PersonAlbumInput;
    type Output = PersonAlbumOutput;

    menu! {
        primary_menu: {
            section! {
                // FIXME I would like to have the person's name in these menu items.
                &fl!("person-menu-rename") => RenameAction,
                &fl!("person-menu-merge") => MergeAction,
                &fl!("person-menu-delete") => DeleteAction,
            }
        }
    }

    view! {
        adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                #[wrap(Some)]
                #[local_ref]
                set_title_widget = &title -> gtk::Label {
                    add_css_class: "title",
                },

                pack_end = &gtk::MenuButton {
                    set_icon_name: "open-menu-symbolic",
                    set_menu_model: Some(&primary_menu),
                },
            },

            #[wrap(Some)]
            set_content = &gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_vexpand: true,
                set_spacing: 12,

                #[local_ref]
                avatar -> adw::Avatar,

                model.album.widget(),
            }
        }
    }

    fn init(
        (state, repo, active_view, thumbnailer): Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let avatar = adw::Avatar::builder()
            .size(NARROW_EDGE_LENGTH)
            .show_initials(true)
            .build();

        let album = Album::builder()
            .launch((
                state.clone(),
                active_view.clone(),
                ViewName::Person,
                AlbumFilter::None,
                thumbnailer,
            ))
            .forward(sender.input_sender(), |msg| match msg {
                AlbumOutput::Selected(id, _) => PersonAlbumInput::Selected(id),
                AlbumOutput::ScrollOffset(offset) => PersonAlbumInput::ScrollOffset(offset),
            });

        let title = gtk::Label::builder().build();

        let model = PersonAlbum {
            repo,
            person: None,
            avatar: avatar.clone(),
            title: title.clone(),
            album,
            active_view,
            picture_ids: vec![],
            edge_length: I32Binding::new(NARROW_EDGE_LENGTH),
        };

        model
            .avatar
            .add_write_only_binding(&model.edge_length, "size");
        let widgets = view_output!();

        let mut actions = RelmActionGroup::<PersonActionGroup>::new();

        let rename_action = {
            let sender = sender.clone();
            RelmAction::<RenameAction>::new_stateless(move |_| {
                sender.input(PersonAlbumInput::RenameDialog);
            })
        };

        let merge_action = {
            let sender = sender.clone();
            RelmAction::<MergeAction>::new_stateless(move |_| {
                sender.input(PersonAlbumInput::MergeDialog);
            })
        };

        let delete_action = {
            let sender = sender.clone();
            RelmAction::<DeleteAction>::new_stateless(move |_| {
                sender.input(PersonAlbumInput::DeleteDialog);
            })
        };

        actions.add_action(rename_action);
        actions.add_action(merge_action);
        actions.add_action(delete_action);
        actions.register_for_widget(&root);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            PersonAlbumInput::Activate => {
                *self.active_view.write() = ViewName::Person;
                self.album.sender().emit(AlbumInput::Activate);
            }
            PersonAlbumInput::Refresh => {
                self.album.sender().emit(AlbumInput::Refresh);
            }
            PersonAlbumInput::Sort(sort) => {
                self.album.sender().emit(AlbumInput::Sort(sort));
                self.album.sender().emit(AlbumInput::ScrollToTop)
                //self.album.sender().emit(AlbumInput::ScrollOffset(0.0));
            }
            PersonAlbumInput::View(person) => {
                info!("Viewing album for person: {}", person.person_id);

                let thumbnail_path = person
                    .large_thumbnail_path
                    .as_ref()
                    .filter(|p| p.exists())
                    .or(person.small_thumbnail_path.as_ref());

                if let Some(ref thumbnail_path) = thumbnail_path {
                    let img = gdk::Texture::from_filename(&thumbnail_path).ok();
                    self.avatar.set_custom_image(img.as_ref());
                }

                self.avatar.set_text(Some(&person.name));

                if !self.avatar.is_visible() {
                    self.avatar.set_visible(true);
                }

                self.picture_ids = self
                    .repo
                    .find_pictures_for_person(person.person_id)
                    .unwrap_or_default();
                info!(
                    "Person {} has {} items to view.",
                    person.person_id,
                    self.picture_ids.len()
                );
                self.album.sender().emit(AlbumInput::Activate);
                self.album
                    .sender()
                    .emit(AlbumInput::Filter(AlbumFilter::Any(
                        self.picture_ids.clone(),
                    )));
                self.album.sender().emit(AlbumInput::ScrollToTop);

                self.title.set_label(&person.name);
                self.person = Some(person);
            }
            PersonAlbumInput::Selected(visual_id) => {
                let _ = sender.output(PersonAlbumOutput::Selected(
                    visual_id,
                    AlbumFilter::Any(self.picture_ids.clone()),
                ));
            }
            PersonAlbumInput::Adapt(layout @ adaptive::Layout::Narrow) => {
                self.edge_length.set_value(NARROW_EDGE_LENGTH);
                // FIXME album should directly subscribe to layout state.
                self.album.sender().emit(AlbumInput::Adapt(layout));
            }
            PersonAlbumInput::Adapt(layout @ adaptive::Layout::Wide) => {
                self.edge_length.set_value(WIDE_EDGE_LENGTH);
                // FIXME album should directly subscribe to layout state.
                self.album.sender().emit(AlbumInput::Adapt(layout));
            }
            PersonAlbumInput::ScrollOffset(offset) => {
                if offset >= 210.0 && self.avatar.is_visible() {
                    self.avatar.set_visible(false);
                } else if offset == 0.0 && !self.avatar.is_visible() {
                    self.avatar.set_visible(true);
                }
            }
            PersonAlbumInput::RenameDialog => {
                let Some(ref person) = self.person else {
                    info!("Asked to rename person, but no person for album");
                    return;
                };
                info!("Renaming {}", person.person_id);

                let person_name = gtk::Entry::builder()
                    .placeholder_text(fl!("person-rename-dialog", "placeholder"))
                    .input_purpose(gtk::InputPurpose::Name)
                    .build();

                let dialog = adw::AlertDialog::builder()
                    .heading(fl!("person-rename-dialog", "heading"))
                    .close_response("cancel")
                    .default_response("rename")
                    .extra_child(&person_name)
                    .build();

                dialog.add_response("cancel", "Cancel");
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");

                dialog.add_response("rename", "Rename");
                dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);

                {
                    let person_name = person_name.clone();
                    let sender = sender.clone();
                    dialog.connect_response(None, move |_, response| {
                        if response == "rename" {
                            let name = person_name.text();
                            sender.input(PersonAlbumInput::Rename(name.into()));
                        }
                    });
                }

                {
                    let person_name = person_name.clone();
                    let sender = sender.clone();
                    let dialog = dialog.clone();
                    person_name.clone().connect_activate(move |_| {
                        dialog.close();
                        let name = person_name.text();
                        sender.input(PersonAlbumInput::Rename(name.into()));
                    });
                }

                if let Some(root) = gtk::Widget::root(self.avatar.widget_ref()) {
                    dialog.present(Some(&root));
                    person_name.grab_focus();
                } else {
                    error!("Couldn't get root widget!");
                }
            }
            PersonAlbumInput::Rename(name) => {
                let Some(ref mut person) = self.person else {
                    info!("Asked to rename person, but no person for album");
                    return;
                };

                info!("Renaming {} to {}", person.name, name);

                if let Err(e) = self.repo.rename_person(person.person_id, &name) {
                    error!("Failed to rename person: {}", e);
                    return;
                }
                self.title.set_label(&name);
                person.name = name;
                let _ = sender.output(PersonAlbumOutput::Renamed);
            }
            PersonAlbumInput::MergeDialog => {
                let Some(ref person) = self.person else {
                    info!("Asked to merge person, but no person for album");
                    return;
                };
                let source_person_id = person.person_id;
                let candidates: Vec<people::Person> = self
                    .repo
                    .all_people()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|candidate| candidate.person_id != source_person_id)
                    .collect();

                if candidates.is_empty() {
                    let dialog = adw::AlertDialog::builder()
                        .heading(fl!("person-merge-dialog", "heading"))
                        .body(fl!("person-merge-dialog", "no-people"))
                        .close_response("close")
                        .default_response("close")
                        .build();
                    dialog.add_response("close", &fl!("person-merge-dialog", "close-button"));
                    if let Some(root) = gtk::Widget::root(self.avatar.widget_ref()) {
                        dialog.present(Some(&root));
                    } else {
                        error!("Couldn't get root widget!");
                    }
                    return;
                }

                let source_name = person.name.clone();
                let people_list = gtk::ListBox::builder()
                    .css_classes(["boxed-list"])
                    .activate_on_single_click(true)
                    .build();
                let scrolled_window = gtk::ScrolledWindow::builder().build();
                scrolled_window.set_min_content_height(300);
                scrolled_window.set_vexpand(true);
                scrolled_window.set_child(Some(&people_list));

                let dialog = adw::AlertDialog::builder()
                    .heading(fl!("person-merge-dialog", "heading"))
                    .body(fl!("person-merge-dialog", "body", name = source_name))
                    .extra_child(&scrolled_window)
                    .close_response("cancel")
                    .default_response("cancel")
                    .build();

                dialog.add_response("cancel", &fl!("person-merge-dialog", "cancel-button"));
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");

                for candidate in candidates {
                    let avatar = adw::Avatar::builder()
                        .size(40)
                        .name(&candidate.name)
                        .build();

                    if let Some(ref thumbnail_path) = candidate.small_thumbnail_path {
                        let img = gdk::Texture::from_filename(thumbnail_path).ok();
                        avatar.set_custom_image(img.as_ref());
                    }

                    let row = adw::ActionRow::builder()
                        .title(candidate.name.clone())
                        .activatable(true)
                        .build();
                    row.add_prefix(&avatar);

                    let sender = sender.clone();
                    let dialog = dialog.clone();
                    let target_person_id = candidate.person_id;
                    row.connect_activate(move |_| {
                        dialog.close();
                        sender.input(PersonAlbumInput::Merge(target_person_id));
                    });

                    people_list.append(&row);
                }

                if let Some(root) = gtk::Widget::root(self.avatar.widget_ref()) {
                    dialog.present(Some(&root));
                } else {
                    error!("Couldn't get root widget!");
                }
            }
            PersonAlbumInput::Merge(target_person_id) => {
                let Some(ref person) = self.person else {
                    info!("Asked to merge person, but no person for album");
                    return;
                };
                let source_person_id = person.person_id;
                info!(
                    "Merging person {} into {}",
                    source_person_id, target_person_id
                );

                if let Err(e) = self.repo.merge_people(source_person_id, target_person_id) {
                    error!("Failed to merge person: {}", e);
                    return;
                }
                self.person = None;
                self.picture_ids.clear();
                let _ = sender.output(PersonAlbumOutput::Merged);
            }
            PersonAlbumInput::DeleteDialog => {
                let Some(ref person) = self.person else {
                    info!("Asked to delete person, but no person for album");
                    return;
                };
                info!("Starting delete flow for person: {}", person.person_id);

                let dialog = adw::AlertDialog::builder()
                    .heading(fl!("person-delete-dialog", "heading"))
                    .body(fl!("person-delete-dialog", "body"))
                    .close_response("cancel")
                    .default_response("delete")
                    .build();

                dialog.add_response("cancel", &fl!("person-delete-dialog", "cancel-button"));
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");

                dialog.add_response("delete", &fl!("person-delete-dialog", "delete-button"));
                dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);

                dialog.connect_response(None, move |_, response| {
                    if response == "delete" {
                        sender.input(PersonAlbumInput::Delete);
                    }
                });

                if let Some(root) = gtk::Widget::root(self.avatar.widget_ref()) {
                    dialog.present(Some(&root));
                } else {
                    error!("Couldn't get root widget!");
                }
            }
            PersonAlbumInput::Delete => {
                let Some(ref person) = self.person else {
                    info!("Asked to delete person, but no person for album");
                    return;
                };
                info!("Deleting person: {}", person.person_id);
                if let Err(e) = self.repo.delete_person(person.person_id) {
                    error!("Failed to delete person: {}", e);
                    return;
                }
                self.person = None;
                self.picture_ids.clear();
                let _ = sender.output(PersonAlbumOutput::Deleted);
            }
        }
    }
}
