// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use relm4::adw::{self, prelude::*};
use relm4::gtk::{self, gdk};
use relm4::prelude::*;
use relm4::*;

use crate::fl;
use fotema_core::FaceId;
use fotema_core::PersonId;
use fotema_core::people;

use tracing::{debug, error};

use std::path::PathBuf;

#[derive(Debug)]
pub enum PersonSelectInput {
    /// Present person selector for a give face.
    Activate(FaceId, PathBuf),

    /// Filter the people list based on the current search text.
    Search,

    /// Associate the face with an existing person with the entered name,
    /// or create a new person if no exact match exists.
    Submit,

    /// Associate a face with a person. Used when user selects person with return key.
    Associate(PersonId),

    /// Associate a face with a person. Used when user clicks person with mouse.
    /// usize is index into vector of people
    AssociateByIndex(usize),
}

#[derive(Debug)]
pub enum PersonSelectOutput {
    /// Face and person association either completed or dismissed.
    Done,
}

pub struct PersonSelect {
    people_repo: people::Repository,

    /// Avatar for face to associate with person.
    avatar: adw::Avatar,

    /// Input box for new person name and search.
    face_name: gtk::Entry,

    /// List of avatars for people.
    people_list: gtk::ListBox,

    /// All known people loaded when the selector is activated.
    all_people: Vec<people::Person>,

    /// Person IDs of people currently shown in `people_list`.
    /// MUST be in same order as `people_list`.
    shown_people: Vec<PersonId>,

    /// ID of face to associate with person,
    face_id: Option<FaceId>,
}

#[relm4::component(pub async)]
impl SimpleAsyncComponent for PersonSelect {
    type Init = people::Repository;
    type Input = PersonSelectInput;
    type Output = PersonSelectOutput;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 8,
            set_margin_all: 12,

            #[local_ref]
            avatar -> adw::Avatar,

            #[local_ref]
            face_name -> gtk::Entry,

            gtk::ScrolledWindow {
                set_vexpand: true,

                #[local_ref]
                people_list -> gtk::ListBox,
            }
        }
    }

    async fn init(
        people_repo: Self::Init,
        root: Self::Root,
        sender: AsyncComponentSender<Self>,
    ) -> AsyncComponentParts<Self> {
        let avatar = adw::Avatar::builder()
            .size(100)
            .show_initials(false)
            .build();

        let face_name = gtk::Entry::builder()
            .placeholder_text(fl!("people-person-search", "placeholder"))
            .input_purpose(gtk::InputPurpose::Name)
            .build();

        let people_list = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .activate_on_single_click(true)
            .build();

        {
            let people_list2 = people_list.clone();
            let sender = sender.clone();
            people_list.connect_row_activated(move |_, row| {
                debug!("activated = {:?}", row);
                if let Some(index) = people_list2.index_of_child(row) {
                    if index >= 0 {
                        sender.input(PersonSelectInput::AssociateByIndex(index as usize));
                    } else {
                        error!("Invalid vector index: {}", index);
                    }
                }
            });
        }

        people_list.connect_row_selected(|_, row| {
            debug!("selected = {:?}", row);
        });

        {
            let sender = sender.clone();
            face_name.connect_changed(move |_| {
                sender.input(PersonSelectInput::Search);
            });
        }

        {
            let sender = sender.clone();
            face_name.connect_activate(move |_| {
                sender.input(PersonSelectInput::Submit);
            });
        }

        let widgets = view_output!();

        let model = Self {
            people_repo,
            avatar,
            face_name,
            people_list,
            all_people: vec![],
            shown_people: vec![],
            face_id: None,
        };

        AsyncComponentParts { model, widgets }
    }

    async fn update(&mut self, msg: Self::Input, sender: AsyncComponentSender<Self>) {
        match msg {
            PersonSelectInput::Activate(face_id, thumbnail) => {
                debug!("Activate for face {}", face_id);

                self.face_id = Some(face_id);
                self.all_people = self.people_repo.all_people().unwrap_or_default();

                // Clear any previous search text. A change event will queue a Search
                // update, but populate the list now so it is ready immediately.
                self.face_name.set_text("");

                let img = gdk::Texture::from_filename(&thumbnail).ok();
                self.avatar.set_custom_image(img.as_ref());

                self.populate_people_list(&sender);
            }
            PersonSelectInput::Search => {
                if self.face_id.is_some() {
                    self.populate_people_list(&sender);
                }
            }
            PersonSelectInput::Submit => {
                let Some(face_id) = self.face_id else {
                    return;
                };

                let name = self.face_name.text().trim().to_string();
                if name.is_empty() {
                    return;
                }

                let name_lower = name.to_lowercase();
                let existing_person_id = self
                    .all_people
                    .iter()
                    .find(|person| person.name.trim().to_lowercase() == name_lower)
                    .map(|person| person.person_id);

                if let Some(person_id) = existing_person_id {
                    debug!(
                        "Associating face {} with existing person {}",
                        face_id, person_id
                    );
                    if let Err(e) = self.people_repo.mark_as_person(face_id, person_id) {
                        error!("Failed associating face with person: {:?}", e);
                    }
                } else {
                    debug!("Face {} is a new person named {}", face_id, name);
                    if let Err(e) = self.people_repo.add_person(face_id, &name) {
                        error!("Failed adding new person: {:?}", e);
                    }
                }

                self.finish(&sender);
            }
            PersonSelectInput::Associate(person_id) => {
                if let Some(face_id) = self.face_id {
                    debug!("Associating face {} with person {}", face_id, person_id);
                    if let Err(e) = self.people_repo.mark_as_person(face_id, person_id) {
                        error!("Failed associating face with person: {:?}", e);
                    }
                }
                self.finish(&sender);
            }
            PersonSelectInput::AssociateByIndex(person_id_index) => {
                if let (Some(face_id), Some(person_id)) = (
                    self.face_id,
                    self.shown_people.get(person_id_index).copied(),
                ) {
                    debug!(
                        "Associating face {} with person {} by index",
                        face_id, person_id
                    );
                    if let Err(e) = self.people_repo.mark_as_person(face_id, person_id) {
                        error!("Failed associating face with person: {:?}", e);
                    }
                }
                self.finish(&sender);
            }
        }
    }
}

impl PersonSelect {
    fn populate_people_list(&mut self, sender: &AsyncComponentSender<Self>) {
        self.people_list.remove_all();
        self.shown_people.clear();

        let query = self.face_name.text().trim().to_lowercase();
        let people = self.all_people.clone();

        for person in people {
            if !query.is_empty() && !person.name.to_lowercase().contains(&query) {
                continue;
            }

            let avatar = adw::Avatar::builder()
                .size(50)
                .name(&person.name)
                .build();

            if let Some(ref thumbnail_path) = person.small_thumbnail_path {
                let img = gdk::Texture::from_filename(thumbnail_path).ok();
                avatar.set_custom_image(img.as_ref());
            }

            let row = adw::ActionRow::builder()
                .title(person.name.clone())
                .activatable(true)
                .build();

            row.add_prefix(&avatar);

            let person_id = person.person_id;
            let sender = AsyncComponentSender::clone(sender);
            row.connect_activate(move |_| {
                sender.input(PersonSelectInput::Associate(person_id));
            });

            self.people_list.append(&row);
            self.shown_people.push(person_id);
        }
    }

    fn finish(&mut self, sender: &AsyncComponentSender<Self>) {
        self.face_id = None;
        self.face_name.set_text("");
        self.people_list.remove_all();
        self.shown_people.clear();
        self.all_people.clear();
        let _ = sender.output(PersonSelectOutput::Done);
    }
}
