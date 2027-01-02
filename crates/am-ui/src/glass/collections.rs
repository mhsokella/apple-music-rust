//! The library and playlist pages reached from the sidebar, and the menu of a
//! track row.

use crate::lang::tr;
use am_config::PlaylistPlace;
use rust_glass::accessibility::Role;
use rust_glass::prelude::*;

use super::{mini_player, GlassApp};
use crate::collection_menu::CollectionMessage;
use crate::library_items::{LibraryMessage, Membership};
use crate::playlist_edit::PlaylistEdit;
use crate::playlist_targets::Target;
use crate::theme::{colors, spacing, Metrics};
use crate::track_menu::TrackMenuMessage;
use crate::video::VideoMsg;
use crate::widgets;
use crate::{App, Message, Screen};

impl GlassApp {
    pub(super) fn draw_recently_added(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Recently Added"), None, app.dark);
        let albums = &app.library.recent_albums;
        let songs = &app.recently_added;
        if albums.is_empty() && songs.is_empty() {
            let wait = app.library_wait(app.library.account_albums.is_some());
            self.track_page(ui, app, songs, tr("No Imported Songs"), wait);
            return;
        }
        if !albums.is_empty() {
            self.draw_albums(ui, albums, usize::MAX, metrics);
        }
        if !songs.is_empty() {
            if !albums.is_empty() {
                widgets::section_title(ui, tr("Local Songs"), app.dark);
            }
            self.draw_tracks(ui, songs, usize::MAX, app);
        }
    }

    pub(super) fn draw_favourites(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Favourites"), None, app.dark);
        let wait = app.library_wait(app.account_favourites.is_some());
        self.track_page(ui, app, &app.favourites, tr("No Favourites"), wait);
    }

    pub(super) fn draw_history(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("History"), None, app.dark);
        if app.history_mode != crate::HistoryMode::Off {
            if ui
                .add(Button::new(tr("Listening Calendar")).icon(Icon::Calendar))
                .clicked()
            {
                self.send(Message::Navigate(Screen::ListeningCalendar));
            }
            ui.space(spacing::MD);
        }
        self.track_page(
            ui,
            app,
            &app.played,
            tr("You Haven’t Listened to Anything Yet"),
            None,
        );
    }

    pub(super) fn draw_songs(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Songs"), None, app.dark);
        self.song_tools(ui, app);
        ui.space(spacing::LG);
        let wait = app.library_wait(app.account_songs_read);
        if app.library.tracks.is_empty() {
            let none = tr("No Songs in the Library");
            self.track_page(ui, app, &app.library.tracks, none, wait);
        } else {
            self.song_list(ui, app);
        }
    }

    /// The songs added from this computer, newest first. With an account they
    /// can be told apart from the ones the other devices have too.
    pub(super) fn draw_local_songs(&mut self, ui: &mut Ui, app: &App) {
        let hint = tr("Songs added from the files on this computer.");
        widgets::page_title(ui, tr("Local Songs"), Some(hint), app.dark);
        if ui
            .add(Button::new(tr("Add Song")).icon(Icon::Plus))
            .clicked()
        {
            self.send(Message::Navigate(Screen::ImportTrack));
        }
        ui.space(spacing::MD);
        let songs = &app.recently_added;
        let mut shown = 0;
        if app.services.apple.read().is_some() && !songs.is_empty() {
            let key = Id::new("local-songs-shown");
            shown = ui.ctx.get::<usize>(key);
            let width = ui.available_width().min(420.0);
            ui.vertical(width, |ui| {
                ui.segmented(
                    &mut shown,
                    &[tr("All"), tr("Only This PC"), tr("All Devices")],
                );
            });
            ui.ctx.set(key, shown);
            ui.space(spacing::MD);
        }
        if shown == 0 {
            self.track_page(ui, app, songs, tr("No Local Songs"), None);
            return;
        }
        let chosen: Vec<_> = songs
            .iter()
            .filter(|track| app.is_shared(&track.id.0) == (shown == 2))
            .cloned()
            .collect();
        if chosen.is_empty() {
            let (title, text) = if shown == 1 {
                (
                    tr("No Songs Only on This PC"),
                    tr("Your local songs are on all your devices."),
                )
            } else {
                (
                    tr("No Shared Songs"),
                    tr("To have one everywhere, choose “Upload to All Devices” from its menu."),
                )
            };
            widgets::empty_state(ui, title, text, app.dark);
        } else {
            self.draw_tracks(ui, &chosen, usize::MAX, app);
        }
    }

    /// `wait` says what an empty page is waiting for: not the same as nothing.
    fn track_page(
        &mut self,
        ui: &mut Ui,
        app: &App,
        tracks: &[am_core::Track],
        empty: &str,
        wait: Option<&str>,
    ) {
        if let (true, Some(wait)) = (tracks.is_empty(), wait) {
            widgets::empty_state(ui, wait, "", app.dark);
        } else if tracks.is_empty() {
            widgets::empty_state(
                ui,
                empty,
                tr("Listen, add favourites or import music to fill this page."),
                app.dark,
            );
        } else {
            self.draw_tracks(ui, tracks, usize::MAX, app);
        }
    }

    pub(super) fn draw_album_page(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Albums"), None, app.dark);
        let wait = app.library_wait(app.library.account_albums.is_some());
        if let (true, Some(wait)) = (app.library.albums.is_empty(), wait) {
            widgets::empty_state(ui, wait, "", app.dark);
        } else if app.library.albums.is_empty() {
            widgets::empty_state(
                ui,
                tr("No Albums"),
                tr("Import your music from Settings."),
                app.dark,
            );
        } else {
            self.album_list(ui, app, metrics);
        }
    }

    /// Asks for the artists and the album of a song, unless they are known or
    /// on their way. After a failure they are asked for again, but not at once.
    pub(super) fn request_links(&mut self, app: &App, track: &am_core::Track) {
        let id = &track.id.0;
        let radio = am_applemusic::radio::is_radio(id);
        if radio || am_catalog::is_local(id) || app.links_for(track).is_some() {
            return;
        }
        if self.links_requested.links(id) {
            self.send(Message::LoadTrackLinks(id.clone()));
        }
    }

    /// The Liquid Glass menu opened with the secondary button on a track.
    ///
    /// Its faces show the actions used most, the choice of a playlist (with
    /// the place the song takes in it), the choice of where it joins the
    /// queue, the pages it leads to, what blocks it, the actions used rarely,
    /// and Last.fm when connected.
    pub(super) fn track_menu(
        &mut self,
        ui: &mut Ui,
        target: &Response,
        track: &am_core::Track,
        app: &App,
    ) {
        self.track_menu_at(ui, target, track, app, None);
    }

    /// In Up Next the row identifies a particular occurrence, even if the
    /// same song is already playing or appears elsewhere in the queue.
    pub(super) fn track_menu_at(
        &mut self,
        ui: &mut Ui,
        target: &Response,
        track: &am_core::Track,
        app: &App,
        queued: Option<usize>,
    ) {
        let player = mini_player::OFFERED
            && !self.mini_player.open
            && !self.big_player.open
            && (target.id == ui.make_id("player-expand")
                || target.id == ui.make_id("player-track-menu"));
        // The choices of the mini player are in the menu of its own button.
        let mini = self.mini_player.open && self.mini_player.more == Some(target.id);
        // Nothing a song offers can be done with a stream of the radio.
        if am_applemusic::radio::is_radio(&track.id.0) {
            if player {
                context_menu(ui.ctx, target, 340.0, |ui| {
                    self.mini_player.menu_item(ui, target.id.with("ctx"));
                });
            }
            return;
        }
        let menu = target.id.with("ctx");
        let face_id = menu.with("face");
        if target.secondary_clicked {
            ui.ctx.set(face_id, 0u8);
            // Needed by "Show Artist" and "Show Album".
            self.request_links(app, track);
            self.send(Message::Video(VideoMsg::LookUp(Box::new(track.clone()))));
            self.look_up_library("songs", &track.id.0);
        }
        let (menu_width, limit) = if self.mini_player.open {
            let width = (ui.ctx.screen.width() - 28.0).clamp(240.0, 296.0);
            let height = (ui.ctx.screen.height() - 140.0).clamp(180.0, 300.0);
            (width, height)
        } else {
            (340.0, (ui.ctx.screen.height() - 90.0).max(240.0))
        };
        context_menu(ui.ctx, target, menu_width, |ui| {
            let face = ui.ctx.get::<u8>(face_id);
            let about = (queued, player);
            match face {
                PLAYLISTS => self.playlist_choices(ui, menu, face_id, track, app),
                QUEUE => self.queue_choices(ui, menu, face_id, track),
                LASTFM => {
                    let current = current_play(track, app.now_playing(), queued);
                    self.lastfm_menu(ui, menu, face_id, track, app, current)
                }
                MINI => self.mini_choices(ui, app, menu, Some(face_id)),
                _ => ScrollArea::new()
                    .id(match face {
                        GO_TO => "track-menu-pages",
                        BLOCK => "track-menu-block",
                        MORE => "track-menu-more",
                        _ => "track-menu",
                    })
                    .max_height(limit.min(MAIN_MENU_HEIGHT))
                    .show(ui, |ui| match face {
                        GO_TO => self.go_to_choices(ui, menu, face_id, track, app),
                        BLOCK => self.block_choices(ui, menu, face_id, track, app),
                        MORE => self.more_choices(ui, menu, face_id, track, app, about),
                        _ => {
                            if mini {
                                let item = MenuItem::new(tr("Mini Player")).icon(Icon::Window);
                                if ui.add(item.chevron()).clicked() {
                                    ui.ctx.set(face_id, MINI);
                                    ui.ctx.request_repaint();
                                }
                                group_line(ui);
                            }
                            self.track_actions(ui, menu, face_id, track, app, about);
                        }
                    }),
            }
        });
    }

    /// The first face of the menu of a track: what is used most, in groups,
    /// and the faces with the rest.
    fn track_actions(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
        (queued, player): (Option<usize>, bool),
    ) {
        let local_row = am_catalog::local_row(&track.id.0);
        let library_song = track.id.0.starts_with("i.");
        let catalog_song = is_catalog_song(track);
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        // What cannot be played offers neither playing nor keeping it.
        let playable = !track.info.unavailable;

        // Playing.
        let current = current_play(track, app.now_playing(), queued);
        if current {
            let playing = app.transport_state() == am_audio::Transport::Playing;
            let (label, icon) = if playing {
                (tr("Stop"), Icon::Pause)
            } else {
                (tr("Play"), Icon::Play)
            };
            if ui.add(MenuItem::new(label).icon(icon)).clicked() {
                // TogglePlay resume a paused current track instead of
                // restarting it from zero through PlayTrack.
                self.send(Message::TogglePlay);
                close(ui);
            }
        } else if playable && ui.add(MenuItem::new(tr("Play")).icon(Icon::Play)).clicked() {
            self.send(if let Some(index) = queued {
                app.play_queue_row(index)
            } else if app.screen == Screen::Search {
                Message::PlayFound {
                    tracks: vec![track.clone()],
                    start: 0,
                }
            } else {
                Message::PlayTrack(Box::new(track.clone()))
            });
            close(ui);
        }
        if playable
            && ui
                .add(MenuItem::new(tr("Play Next")).icon(Icon::Forward))
                .clicked()
        {
            self.send(Message::QueueAddFirst(track.clone()));
            close(ui);
        }
        if playable
            && ui
                .add(
                    MenuItem::new(tr("Add to Queue"))
                        .icon(Icon::Layers)
                        .chevron(),
                )
                .clicked()
        {
            ui.ctx.set(face_id, QUEUE);
            ui.ctx.request_repaint();
        }
        if current || playable {
            group_line(ui);
        }

        // Keeping.
        let membership = app.library_membership(&track.id.0);
        if catalog_song && playable && app.connected() {
            if let Some((label, icon, enabled)) = membership.adding() {
                let clicked = ui.add_enabled(enabled, |ui| {
                    ui.add(MenuItem::new(label).icon(icon)).clicked()
                });
                if clicked {
                    self.send(Message::Collection(CollectionMessage::Library(
                        LibraryMessage::AddSong(Box::new(track.clone())),
                    )));
                    close(ui);
                }
            }
        }
        if playable
            && ui
                .add(
                    MenuItem::new(tr("Add to Playlist"))
                        .icon(Icon::Music)
                        .chevron(),
                )
                .clicked()
        {
            ui.ctx.set(face_id, PLAYLISTS);
            ui.ctx.request_repaint();
        }
        if playable && !am_catalog::is_local(&track.id.0) {
            if app.is_downloaded(&track.id.0) {
                if ui
                    .add(MenuItem::new(tr("Remove Download")).icon(Icon::Download))
                    .clicked()
                {
                    self.send(Message::RemoveDownload(track.id.0.clone()));
                    close(ui);
                }
            } else if app.download_pending(&track.id.0) {
                ui.add_enabled(false, |ui| {
                    ui.add(MenuItem::new(tr("Downloading…")).icon(Icon::Download));
                });
            } else if ui
                .add(MenuItem::new(tr("Download")).icon(Icon::Download))
                .clicked()
            {
                self.send(Message::DownloadTrack(Box::new(track.clone())));
                close(ui);
            }
        }
        let favourite = app.favourite_ids.contains(&track.id.0);
        let label = if favourite {
            tr("Remove from Favourites")
        } else {
            tr("Add to Favourites")
        };
        if ui.add(MenuItem::new(label).icon(Icon::Heart)).clicked() {
            self.send(Message::ToggleFavourite(Box::new(track.clone())));
            close(ui);
        }
        // Pin: shared with the account, so the other devices show it too.
        if library_song {
            let pinned = app.song_pinned(&track.id.0);
            let (label, icon) = if pinned {
                (tr("Unpin Song"), Icon::Pin)
            } else {
                (tr("Pin Song"), Icon::Pin)
            };
            if ui.add(MenuItem::new(label).icon(icon)).clicked() {
                self.send(Message::TrackMenu(TrackMenuMessage::Pin {
                    id: track.id.0.clone(),
                    pin: !pinned,
                }));
                close(ui);
            }
        }
        group_line(ui);

        // Where it leads.
        if ui
            .add(MenuItem::new(tr("Go to")).icon(Icon::Location).chevron())
            .clicked()
        {
            ui.ctx.set(face_id, GO_TO);
            ui.ctx.request_repaint();
        }
        if catalog_song
            && ui
                .add(MenuItem::new(tr("Share")).icon(Icon::Share))
                .clicked()
        {
            let link = app
                .links_for(track)
                .and_then(|links| links.url.clone())
                .unwrap_or_else(|| {
                    let storefront = app.services.storefront.lock().0.clone();
                    format!("https://music.apple.com/{storefront}/song/{}", track.id.0)
                });
            ui.ctx.copy_text(link);
            ui.ctx.toast(Some(Icon::Check), tr("Song link copied"));
            close(ui);
        }
        if playable
            && (catalog_song || local_row.is_some())
            && ui
                .add(MenuItem::new(tr("Create Station")).icon(Icon::Flash))
                .clicked()
        {
            self.send(Message::CreateStation(Box::new(track.clone())));
            close(ui);
        }
        group_line(ui);

        // Hearing less of it. Apple's own songs alone can be suggested less.
        let (label, icon) = if local_row.is_none() {
            (tr("Suggest Less and Block"), Icon::Block)
        } else {
            (tr("Block"), Icon::Block)
        };
        if ui.add(MenuItem::new(label).icon(icon).chevron()).clicked() {
            ui.ctx.set(face_id, BLOCK);
            ui.ctx.request_repaint();
        }
        if player || self.has_more(track, app, current) {
            if ui
                .add(
                    MenuItem::new(tr("More Actions"))
                        .icon(Icon::Ellipsis)
                        .chevron(),
                )
                .clicked()
            {
                ui.ctx.set(face_id, MORE);
                ui.ctx.request_repaint();
            }
        } else {
            // A page with one row would only be a step more.
            self.properties_item(ui, menu, track);
        }

        // What takes the song away stays last.
        let upcoming = match queued {
            Some(index) => app.queue_key(index).is_some() && app.can_remove_queue_row(index),
            None => app
                .queue()
                .iter()
                .skip(app.queue_index() + 1)
                .any(|queued| queued.id == track.id),
        };
        let removable = app.removable_from(track);
        let deletable = local_row.is_some() || membership == Membership::In;
        if upcoming || removable.is_some() || deletable {
            group_line(ui);
        }
        if upcoming
            && ui
                .add(MenuItem::new(tr("Remove from Queue")).icon(Icon::Close))
                .clicked()
        {
            if let Some(index) = queued {
                if let Some(row) = app.queue_row(index) {
                    self.send(Message::RemoveQueueRow(row));
                }
            } else {
                self.send(Message::QueueRemove(track.id.0.clone()));
            }
            close(ui);
        }
        if let Some(playlist) = removable {
            if ui
                .add(
                    MenuItem::new(tr("Remove from Playlist"))
                        .icon(Icon::Minus)
                        .destructive(),
                )
                .clicked()
            {
                self.send(Message::PlaylistEdit(PlaylistEdit::Remove {
                    playlist: playlist.to_string(),
                    track: Box::new(track.clone()),
                }));
                close(ui);
            }
        }
        if deletable
            && ui
                .add(
                    MenuItem::new(tr("Delete from Library"))
                        .icon(Icon::Trash)
                        .destructive(),
                )
                .clicked()
        {
            self.track_deletion = Some(super::TrackDeletion {
                track: track.clone(),
            });
            self.playlist_deletion = None;
            close(ui);
        }
    }

    /// The pages a song leads to.
    fn go_to_choices(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
    ) {
        back_item(ui, face_id);
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        // With several artists each has a row of its own.
        let artists = app.links_for(track).map_or(0, |links| links.artists.len());
        if artists > 1 {
            self.author_rows(ui, menu, track, app);
        } else if ui
            .add(MenuItem::new(tr("Show Artist")).icon(Icon::User))
            .clicked()
        {
            self.send(Message::OpenTrackArtist {
                id: track.id.0.clone(),
                name: track.artist.clone(),
            });
            close(ui);
        }
        if let Some(open) = open_album(track, app.links_for(track)) {
            if ui
                .add(MenuItem::new(tr("Show Album")).icon(Icon::Music))
                .clicked()
            {
                self.send(open);
                close(ui);
            }
        }
        // It may arrive while the menu is open: down here it moves nothing.
        if let Some(video) = app.song_video(&track.id.0) {
            if ui
                .add(MenuItem::new(tr("Watch the video")).icon(Icon::Play))
                .clicked()
            {
                self.send(Message::Video(VideoMsg::Open(video.clone())));
                close(ui);
            }
        }
    }

    /// What keeps a song, or its artists, from being played by itself.
    fn block_choices(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
    ) {
        back_item(ui, face_id);
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        if am_catalog::local_row(&track.id.0).is_none()
            && ui
                .add(MenuItem::new(tr("Suggest Less")).icon(Icon::ChevronDown))
                .clicked()
        {
            self.send(Message::TrackMenu(TrackMenuMessage::SuggestLess(Box::new(
                track.clone(),
            ))));
            close(ui);
        }
        if self.block_items(ui, app, track) {
            close(ui);
        }
    }

    /// Whether the song has more than its properties among what is rarely
    /// needed.
    fn has_more(&self, track: &am_core::Track, app: &App, current: bool) -> bool {
        am_catalog::local_row(&track.id.0).is_some()
            || app.can_share(&track.id.0)
            || lastfm_offered(track, app, current)
    }

    fn properties_item(&mut self, ui: &mut Ui, menu: Id, track: &am_core::Track) {
        if ui
            .add(MenuItem::new(tr("Properties…")).icon(Icon::Info))
            .clicked()
        {
            self.properties = Some(super::properties::PropertiesWindow::new(track.clone()));
            self.send(Message::TrackMenu(TrackMenuMessage::Properties(Box::new(
                track.clone(),
            ))));
            ui.ctx.set_popup(menu, false);
        }
    }

    /// What is rarely needed.
    fn more_choices(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
        (queued, player): (Option<usize>, bool),
    ) {
        back_item(ui, face_id);
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        let current = current_play(track, app.now_playing(), queued);
        self.properties_item(ui, menu, track);
        if let Some(row) = am_catalog::local_row(&track.id.0) {
            let label = match app.services.platform.os {
                am_platform::Os::Windows => tr("Show in Explorer"),
                am_platform::Os::MacOs => tr("Show in Finder"),
                _ => tr("Open Folder"),
            };
            if ui.add(MenuItem::new(label).icon(Icon::Folder)).clicked() {
                self.send(Message::TrackMenu(TrackMenuMessage::RevealFile(row)));
                close(ui);
            }
        }
        if lastfm_offered(track, app, current)
            && ui
                .add(MenuItem::new("Last.fm").icon(Icon::Radio).chevron())
                .clicked()
        {
            ui.ctx.set(face_id, LASTFM);
            ui.ctx.request_repaint();
        }
        if app.can_share(&track.id.0)
            && ui
                .add(MenuItem::new(tr("Upload to All Devices")).icon(Icon::ArrowUp))
                .clicked()
        {
            self.send(Message::UploadToCloudThenAdd {
                playlist: None,
                track: Box::new(track.clone()),
                front: false,
                random: false,
            });
            close(ui);
        }
        if player {
            self.mini_player.menu_item(ui, menu);
        }
    }

    /// Where the song joins the queue.
    fn queue_choices(&mut self, ui: &mut Ui, menu: Id, face_id: Id, track: &am_core::Track) {
        back_item(ui, face_id);
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        if ui
            .add(MenuItem::new(tr("Last")).icon(Icon::ChevronDown))
            .clicked()
        {
            self.send(Message::QueueAdd(vec![track.clone()]));
            close(ui);
        }
        if ui
            .add(MenuItem::new(tr("At Random")).icon(Icon::Flash))
            .clicked()
        {
            self.send(Message::QueueAddRandom(track.clone()));
            close(ui);
        }
    }

    /// The artists of a song, each with the round picture Apple has for them.
    fn author_rows(&mut self, ui: &mut Ui, menu: Id, track: &am_core::Track, app: &App) {
        let Some(links) = app.links_for(track) else {
            return;
        };
        for (index, (id, name)) in links.artists.iter().enumerate() {
            let picture = links
                .artist_pictures
                .get(index)
                .cloned()
                .flatten()
                .map(|url_template| am_core::Artwork {
                    url_template,
                    width: Some(ARTIST_PICTURE),
                    height: Some(ARTIST_PICTURE),
                });
            let response = ui.allocate_response(vec2(ui.available_width(), 44.0), Sense::Click);
            ui.ctx.focusable(response.id);
            if let Some(node) = ui.access(response.id, Role::MenuItem, response.rect) {
                node.label = name.as_str().into();
            }
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                ui.painter().fill(
                    response.rect.shrink(2.0),
                    Corner::Radius(10.0),
                    colors::grouped(app.dark),
                );
            }
            let circle =
                Rect::from_center_size(response.rect.min + vec2(26.0, 22.0), Vec2::splat(32.0));
            match self.large_artwork(picture.as_ref()) {
                Some(image) => ui.painter().image(
                    circle,
                    Corner::Capsule,
                    image,
                    rect(0.0, 0.0, 1.0, 1.0),
                    Color::WHITE,
                ),
                None => {
                    ui.painter()
                        .fill(circle, Corner::Capsule, colors::grouped(app.dark));
                    ui.painter().icon(
                        circle.center(),
                        14.0,
                        Icon::User,
                        colors::secondary(app.dark),
                    );
                }
            }
            let name = widgets::fitted(name, 230.0, 15.0);
            widgets::text(
                ui,
                response.rect.min + vec2(52.0, 13.0),
                &name,
                15.0,
                Weight::Regular,
                colors::label(app.dark),
            );
            if response.clicked() {
                self.send(Message::OpenArtistPage {
                    id: id.clone(),
                    name: links.artists[index].1.clone(),
                });
                ui.ctx.set_popup(menu, false);
            }
        }
    }

    /// Every playlist `track` can be added to, after the place it takes in
    /// them: the ones kept here and, for a song of Apple Music, the account's.
    fn playlist_choices(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
    ) {
        back_item(ui, face_id);
        let mut place = app.services.config.lock().ui.playlist_place;
        for (choice, label, icon) in [
            (PlaylistPlace::End, tr("At the end"), Icon::ChevronDown),
            (PlaylistPlace::Start, tr("At the start"), Icon::ChevronUp),
            (PlaylistPlace::Random, tr("At Random"), Icon::Flash),
        ] {
            let item = MenuItem::new(label).icon(icon).checked(place == choice);
            if ui.add(item).clicked() {
                place = choice;
                self.send(Message::SetPlaylistPlace(place));
            }
        }
        let front = place == PlaylistPlace::Start;
        let random = place == PlaylistPlace::Random;
        ui.secondary(tr("  in the playlist:"));
        // The account's playlists host every song: a track of this computer
        // joins one by being uploaded to the cloud library on the way in.
        let (targets, recent) = app.playlist_targets(|_| true);
        let account = targets.iter().any(|t| matches!(t, Target::Account(_)));
        if app.can_share(&track.id.0) && account {
            ui.caption(tr("  Those of your account (♥) upload it to Apple."));
        }
        // A song of this computer is uploaded to the cloud library first:
        // Apple's playlists take only the songs their library keeps. A song of
        // Apple goes in directly.
        let uploaded = am_catalog::local_row(&track.id.0).is_some();
        if let Some(target) = target_rows(ui, "playlist-choices", &targets, recent) {
            let track = Box::new(track.clone());
            self.send(match target {
                Target::Local(playlist) if random => Message::AddToPlaylistRandom {
                    playlist: playlist.id,
                    track,
                },
                Target::Local(playlist) => Message::AddToPlaylist {
                    playlist: playlist.id,
                    track,
                    front,
                },
                // The upload flow keeps the requested position; random is resolved
                // after Apple returns the library twin of the uploaded song.
                Target::Account(playlist) if uploaded => Message::UploadToCloudThenAdd {
                    playlist: Some(playlist.id.0.clone()),
                    track,
                    front,
                    random,
                },
                Target::Account(playlist) if random => {
                    Message::TrackMenu(TrackMenuMessage::AddRandomToAccount {
                        playlist: playlist.id.0.clone(),
                        track,
                    })
                }
                Target::Account(playlist) => Message::PlaylistEdit(PlaylistEdit::AddToAccount {
                    playlist: playlist.id.0.clone(),
                    track,
                    front,
                }),
            });
            ui.ctx.set_popup(menu, false);
        }
        if ui
            .add(MenuItem::new(tr("New Playlist…")).icon(Icon::Star))
            .clicked()
        {
            self.send(Message::Navigate(Screen::NewPlaylist));
            ui.ctx.set_popup(menu, false);
        }
    }
}

/// Height the first face of the track menu takes at most, before it scrolls.
const MAIN_MENU_HEIGHT: f32 = 640.0;
/// The height of [`group_line`].
const LINE: f32 = 9.0;
/// Pixels of the picture asked for each artist of the author menu.
const ARTIST_PICTURE: u32 = 120;

// The faces of the menu of a song, after the first.
const PLAYLISTS: u8 = 1;
const QUEUE: u8 = 2;
const GO_TO: u8 = 3;
const LASTFM: u8 = 4;
const BLOCK: u8 = 5;
const MINI: u8 = 7;
pub(super) const MORE: u8 = 6;

fn lastfm_offered(track: &am_core::Track, app: &App, current: bool) -> bool {
    !app.lastfm.sharing_paused
        && !app.lastfm.storage_failed()
        && app.lastfm.profile.as_ref().is_some_and(|p| p.connected())
        && (current || app.lastfm.action_song(track, false).is_some())
}

fn is_catalog_song(track: &am_core::Track) -> bool {
    !track.id.0.is_empty() && track.id.0.bytes().all(|b| b.is_ascii_digit())
}

/// The rows of the playlists a song can go in, with a line after the `recent` ones.
/// It returns the one clicked.
pub(super) fn target_rows<'t, 'a>(
    ui: &mut Ui,
    id: &'static str,
    targets: &'t [Target<'a>],
    recent: usize,
) -> Option<&'t Target<'a>> {
    if targets.is_empty() {
        return None;
    }
    let line = recent > 0 && recent < targets.len();
    // Past eight playlists the list scrolls, so the menu stays on screen.
    let height = targets.len().min(8) as f32 * 38.0 + if line { LINE } else { 0.0 };
    let mut clicked = None;
    ScrollArea::new().id(id).height(height).show(ui, |ui| {
        for (index, target) in targets.iter().enumerate() {
            if line && index == recent {
                group_line(ui);
            }
            let icon = match target {
                Target::Local(_) => Icon::Layers,
                Target::Account(_) => Icon::Heart,
            };
            let name = widgets::fitted(target.name(), 200.0, 17.0);
            if ui.add(MenuItem::new(&name).icon(icon)).clicked() {
                clicked = Some(target);
            }
        }
    });
    clicked
}

/// The thin line between two groups of a menu.
fn group_line(ui: &mut Ui) {
    ui.space(4.0);
    ui.separator();
    ui.space(4.0);
}

/// The same song can be playing now and appear again in Playing Next.
/// Only menus for the current play can change that play's scrobble.
fn current_play(
    track: &am_core::Track,
    now: Option<&am_core::Track>,
    queued: Option<usize>,
) -> bool {
    queued.is_none() && now.is_some_and(|song| song.id == track.id)
}

/// The row that goes back to the first face of the menu.
pub(super) fn back_item(ui: &mut Ui, face_id: Id) {
    back_to(ui, face_id, 0);
}

/// The row that goes back to `face`.
pub(super) fn back_to(ui: &mut Ui, face_id: Id, face: u8) {
    if ui
        .add(MenuItem::new(tr("Back")).icon(Icon::ChevronLeft))
        .clicked()
    {
        ui.ctx.set(face_id, face);
        ui.ctx.request_repaint();
    }
}

/// What "Show Album" does for a song; `None` for a file without an album. The
/// links of the song may still be on their way, or have failed to arrive: the
/// album is then looked up when it is chosen, rather than missing from the menu.
fn open_album(
    track: &am_core::Track,
    links: Option<&am_applemusic::client::SongLinks>,
) -> Option<Message> {
    if am_catalog::is_local(&track.id.0) {
        return (!track.album.is_empty())
            .then(|| Message::OpenAlbum(am_catalog::local_album_id(&track.artist, &track.album)));
    }
    let known = track.album_id.as_ref().map(|id| id.0.clone());
    Some(
        match known.or_else(|| links.and_then(|links| links.album.clone())) {
            Some(album) => Message::OpenAlbum(album),
            None => Message::OpenTrackAlbum(track.id.0.clone()),
        },
    )
}

#[cfg(test)]
mod current_play_tests {
    use super::current_play;
    use crate::glass::preview_tests::track;

    #[test]
    fn a_queued_copy_has_no_actions_for_the_current_play() {
        let playing = track(0);
        let copy = playing.clone();
        assert!(current_play(&copy, Some(&playing), None));
        assert!(!current_play(&copy, Some(&playing), Some(0)));
        assert!(!current_play(&copy, Some(&playing), Some(7)));
        assert!(!current_play(&track(1), Some(&playing), None));
        assert!(!current_play(&copy, None, None));
    }
}

#[cfg(test)]
mod album_tests {
    use super::*;
    use am_core::Id;

    #[test]
    fn every_apple_song_offers_its_album() {
        let mut track = crate::glass::preview_tests::track(0);
        track.id = Id::new("42");
        track.album_id = None;
        let links = am_applemusic::client::SongLinks {
            album: Some("7".into()),
            ..Default::default()
        };
        let opened = |track: &_, links| open_album(track, links);
        assert!(matches!(opened(&track, None), Some(Message::OpenTrackAlbum(id)) if id == "42"));
        assert!(matches!(opened(&track, Some(&links)), Some(Message::OpenAlbum(id)) if id == "7"));
        track.album_id = Some(Id::new("9"));
        assert!(matches!(opened(&track, None), Some(Message::OpenAlbum(id)) if id == "9"));
        track.id = Id::new("local:1");
        track.album = String::new();
        assert!(opened(&track, None).is_none());
    }
}
