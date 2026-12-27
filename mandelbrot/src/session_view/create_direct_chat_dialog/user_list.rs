use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use suite_common::contacts::{MatrixContact, read_matrix_contacts};
use tokio::sync::OnceCell as AsyncOnceCell;
use tracing::error;

use super::{
    DirectChatUser,
    search_results::{SearchResult, SearchResultSource, merge_search_results},
};
use crate::{prelude::*, session::Session, spawn, spawn_tokio, utils::LoadingState};

/// The contacts of the desktop's address book with a Matrix ID.
///
/// They are read once, the first time that this is called. The list is empty
/// if there is no address book, or no access to it.
async fn matrix_contacts() -> &'static [MatrixContact] {
    static CONTACTS: AsyncOnceCell<Vec<MatrixContact>> = AsyncOnceCell::const_new();

    CONTACTS
        .get_or_init(|| async {
            gio::spawn_blocking(read_matrix_contacts)
                .await
                .unwrap_or_default()
        })
        .await
}

/// Construct the user to present for the given search result.
fn new_user(session: &Session, result: &SearchResult) -> DirectChatUser {
    let user = DirectChatUser::new(
        session,
        result.user_id.clone(),
        result.display_name.as_deref(),
        result.avatar_url.clone(),
    );

    // Fetch the avatar and display name of the user whose ID was typed. This must
    // never be done for a contact, see `SearchResultSource::Contacts`.
    if result.source == SearchResultSource::SearchTerm {
        spawn!(clone!(
            #[weak]
            user,
            async move {
                let _ = user.load_profile().await;
            }
        ));
    }

    user
}

/// The state of the search on the server.
#[derive(Debug, Default)]
enum ServerSearch {
    /// The server has not answered yet.
    #[default]
    Pending,
    /// The server answered with these results.
    Done(Vec<SearchResult>),
    /// The search failed.
    Failed,
}

mod imp {
    use std::cell::{Cell, RefCell};

    use tokio::task::AbortHandle;

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::DirectChatUserList)]
    pub struct DirectChatUserList {
        /// The current list of results, and the users to present them.
        list: RefCell<Vec<(SearchResult, DirectChatUser)>>,
        /// The contacts of the desktop's address book.
        contacts: Cell<&'static [MatrixContact]>,
        /// The state of the search on the server for the current search term.
        server_search: RefCell<ServerSearch>,
        /// The current session.
        #[property(get, construct_only)]
        session: glib::WeakRef<Session>,
        /// The state of the list.
        #[property(get, builder(LoadingState::default()))]
        loading_state: Cell<LoadingState>,
        /// The search term.
        #[property(get, set = Self::set_search_term, explicit_notify, nullable)]
        search_term: RefCell<Option<String>>,
        abort_handle: RefCell<Option<AbortHandle>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DirectChatUserList {
        const NAME: &'static str = "DirectChatUserList";
        type Type = super::DirectChatUserList;
        type Interfaces = (gio::ListModel,);
    }

    #[glib::derived_properties]
    impl ObjectImpl for DirectChatUserList {}

    impl ListModelImpl for DirectChatUserList {
        fn item_type(&self) -> glib::Type {
            DirectChatUser::static_type()
        }

        fn n_items(&self) -> u32 {
            self.list.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.list
                .borrow()
                .get(position as usize)
                .map(|(_, user)| user.clone())
                .and_upcast()
        }
    }

    impl DirectChatUserList {
        /// Set the search term.
        fn set_search_term(&self, search_term: Option<String>) {
            let search_term = search_term.filter(|s| !s.is_empty());

            if search_term == *self.search_term.borrow() {
                return;
            }

            self.search_term.replace(search_term.clone());
            // The results for the previous search term must not be used for this one.
            self.server_search.replace(ServerSearch::Pending);

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.search_users(search_term).await;
                }
            ));

            self.obj().notify_search_term();
        }

        /// Set the loading state of the list.
        fn set_loading_state(&self, state: LoadingState) {
            if self.loading_state.get() == state {
                return;
            }

            self.loading_state.set(state);
            self.obj().notify_loading_state();
        }

        /// Set the desktop's contacts, and show those that match the current
        /// search term.
        pub(super) fn set_contacts(&self, contacts: &'static [MatrixContact]) {
            if contacts.is_empty() {
                return;
            }

            self.contacts.set(contacts);

            if self.search_term.borrow().is_some() {
                self.update_results();
            }
        }

        /// Update the list and its loading state for the current search term,
        /// from the contacts and the state of the server search.
        fn update_results(&self) {
            let Some(session) = self.session.upgrade() else {
                return;
            };

            let results = {
                let search_term = self.search_term.borrow();
                let server_search = self.server_search.borrow();
                let server_results = match &*server_search {
                    ServerSearch::Done(results) => Some(results.as_slice()),
                    ServerSearch::Pending | ServerSearch::Failed => None,
                };

                merge_search_results(
                    search_term.as_deref().unwrap_or_default(),
                    session.user_id(),
                    self.contacts.get(),
                    server_results,
                )
            };

            // Contacts are shown without waiting for the server, and even if it
            // fails.
            let state = match &*self.server_search.borrow() {
                ServerSearch::Pending if results.is_empty() => LoadingState::Loading,
                ServerSearch::Failed if results.is_empty() => LoadingState::Error,
                _ => LoadingState::Ready,
            };

            self.loading_state.set(state);
            self.set_results(&session, results);
            // Always notify, so the view leaves the page of a chat that could not
            // be created even if the results are the same.
            self.obj().notify_loading_state();
        }

        /// Replace the list of results.
        ///
        /// The users that are already in the list are kept, so that the rows of
        /// the contacts do not change when the server answers.
        fn set_results(&self, session: &Session, results: Vec<SearchResult>) {
            let old_list = self.list.take();
            let new_list = results
                .into_iter()
                .map(|result| {
                    let user = old_list
                        .iter()
                        .find(|(old_result, _)| *old_result == result)
                        .map_or_else(|| new_user(session, &result), |(_, user)| user.clone());
                    (result, user)
                })
                .collect::<Vec<_>>();

            let unchanged = old_list
                .iter()
                .zip(&new_list)
                .take_while(|((_, old_user), (_, new_user))| old_user == new_user)
                .count();
            let removed = old_list.len() - unchanged;
            let added = new_list.len() - unchanged;

            self.list.replace(new_list);

            if removed != 0 || added != 0 {
                self.obj()
                    .items_changed(unchanged as u32, removed as u32, added as u32);
            }
        }

        /// Update the list of users for the given search term.
        async fn search_users(&self, search_term: Option<String>) {
            let Some(search_term) = search_term else {
                self.set_loading_state(LoadingState::Initial);
                return;
            };

            let Some(session) = self.session.upgrade() else {
                return;
            };
            let client = session.client();

            self.update_results();

            let search_term_clone = search_term.clone();
            let handle =
                spawn_tokio!(async move { client.search_users(&search_term_clone, 20).await });

            if let Some(abort_handle) = self.abort_handle.replace(Some(handle.abort_handle())) {
                abort_handle.abort();
            }

            let Ok(result) = handle.await else {
                // The future was aborted, which means that there is a new search term, we have
                // nothing to do.
                return;
            };

            // Check that the search term is the current one, in case the future was not
            // aborted in time.
            if self
                .search_term
                .borrow()
                .as_ref()
                .is_none_or(|term| *term != search_term)
            {
                return;
            }

            self.abort_handle.take();

            let server_search = match result {
                Ok(response) => ServerSearch::Done(
                    response
                        .results
                        .into_iter()
                        .map(|user| SearchResult {
                            source: SearchResultSource::Server,
                            user_id: user.user_id,
                            display_name: user.display_name,
                            avatar_url: user.avatar_url,
                        })
                        .collect(),
                ),
                Err(error) => {
                    error!("Could not search users: {error}");
                    ServerSearch::Failed
                }
            };

            self.server_search.replace(server_search);
            self.update_results();
        }
    }
}

glib::wrapper! {
    /// List of the desktop's contacts and of the users in the server's user
    /// directory matching a search term.
    pub struct DirectChatUserList(ObjectSubclass<imp::DirectChatUserList>)
        @implements gio::ListModel;
}

impl DirectChatUserList {
    pub fn new(session: &Session) -> Self {
        Self::with_contacts(session, matrix_contacts())
    }

    /// Construct a list that offers the given contacts when they are loaded.
    pub(super) fn with_contacts(
        session: &Session,
        contacts: impl Future<Output = &'static [MatrixContact]> + 'static,
    ) -> Self {
        let obj: Self = glib::Object::builder().property("session", session).build();

        spawn!(clone!(
            #[weak]
            obj,
            async move {
                obj.imp().set_contacts(contacts.await);
            }
        ));

        obj
    }
}
