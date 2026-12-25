use super::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Projects {
    active: Option<String>,
    name: String,
    chosen_threads: HashMap<String, String>,
    pub(super) indexing: HashSet<String>,
    delete_armed: bool,
    watch_project: Option<String>,
    thread_lists: HashMap<String, Vec<(String, String)>>,
    names: Option<Arc<Vec<(String, String)>>>,
    memberships: HashMap<String, Arc<Vec<(String, String)>>>,
    details: Option<(String, Arc<ProjectDetails>)>,
    /// The new project name typed in the save menu.
    menu_name: String,
}

#[derive(Default)]
struct ProjectDetails {
    sources: Vec<(VideoCard, bool)>,
    drafts: Vec<String>,
}

impl Projects {
    pub(super) fn invalidate_details(&mut self) {
        self.details = None;
    }

    fn invalidate_projects(&mut self) {
        self.names = None;
        self.memberships.clear();
        self.invalidate_details();
    }

    pub(super) fn selected_thread<'a>(&'a self, scope: &'a str) -> &'a str {
        self.chosen_threads.get(scope).map_or(scope, String::as_str)
    }
}

fn project_names(conn: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    conn.prepare("SELECT id, name FROM watch_projects ORDER BY name, id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

fn project_details(conn: &Connection, project: &str) -> rusqlite::Result<ProjectDetails> {
    let mut stmt = conn.prepare(
        "SELECT v.card, t.video IS NOT NULL FROM watch_project_videos v
         LEFT JOIN watch_transcripts t ON t.video = v.video
         WHERE v.project = ?1 ORDER BY v.rowid",
    )?;
    let rows = stmt.query_map([project], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
    let sources = rows
        .filter_map(|row| {
            let (card, indexed) = row.ok()?;
            Some((serde_json::from_str(&card).ok()?, indexed))
        })
        .collect();
    let drafts = conn
        .prepare("SELECT body FROM watch_project_drafts WHERE project = ?1 ORDER BY id")?
        .query_map([project], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ProjectDetails { sources, drafts })
}

fn replace_transcript(
    conn: &Connection,
    video: &str,
    label: &str,
    text: &str,
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO watch_transcripts(video, label, body) VALUES (?1, ?2, ?3)",
        params![video, label, text],
    )?;
    tx.execute(
        "DELETE FROM watch_transcript_search WHERE video = ?1",
        [video],
    )?;
    let mut lines = text.lines().peekable();
    while lines.peek().is_some() {
        let chunk = lines.by_ref().take(16).collect::<Vec<_>>().join("\n");
        tx.execute(
            "INSERT INTO watch_transcript_search(video, body) VALUES (?1, ?2)",
            params![video, chunk],
        )?;
    }
    tx.commit()
}

pub(super) fn index_background(
    db_path: PathBuf,
    tx: Sender<Msg>,
    ctx: egui::Context,
    id: String,
    label: String,
    text: String,
) {
    std::thread::spawn(move || {
        let result = Connection::open(db_path)
            .and_then(|conn| replace_transcript(&conn, &id, &label, &text))
            .map_err(|_| "Couldn’t save the transcript.".to_owned());
        let _ = tx.send(Msg::TranscriptIndexed(id, result));
        ctx.request_repaint();
    });
}

fn search_terms(request: &str) -> String {
    request
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .take(32)
        .map(|word| format!("\"{word}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub(super) async fn video_context(
    video: String,
    transcript: String,
    request: &str,
) -> Result<String, String> {
    if transcript.len() <= crate::summary::TRANSCRIPT_LIMIT {
        return Ok(transcript);
    }
    let terms = search_terms(request);
    tokio::task::spawn_blocking(move || -> rusqlite::Result<String> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE watch_transcripts(video TEXT PRIMARY KEY, label TEXT NOT NULL, body TEXT NOT NULL);
             CREATE VIRTUAL TABLE watch_transcript_search USING fts5(video UNINDEXED, body);"
        )?;
        replace_transcript(&conn, &video, "", &transcript)?;
        if !terms.is_empty() {
            let mut stmt = conn.prepare("SELECT body FROM watch_transcript_search
                WHERE watch_transcript_search MATCH ?1 ORDER BY rank LIMIT 8")?;
            let hits: Vec<String> = stmt.query_map([terms], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if !hits.is_empty() {
                return Ok(hits.join("\n\n"));
            }
        }
        Ok(transcript)
    }).await.map_err(|_| "Transcript search stopped.")?
        .map_err(|_| "Couldn’t search this transcript.".to_owned())
}

fn title_words(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn named_sources(conn: &Connection, project: &str, request: &str) -> rusqlite::Result<String> {
    let request = format!(" {} ", title_words(request));
    let mut stmt =
        conn.prepare("SELECT video, card FROM watch_project_videos WHERE project = ?1")?;
    let rows = stmt.query_map([project], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut named = Vec::new();
    for row in rows {
        let (id, card) = row?;
        if let Ok(card) = serde_json::from_str::<VideoCard>(&card) {
            let title = title_words(&card.title);
            if !title.is_empty() && request.contains(&format!(" {title} ")) {
                named.push(id);
            }
        }
    }
    Ok(serde_json::Value::from(named).to_string())
}

fn excerpts(conn: &Connection, project: &str, request: &str) -> rusqlite::Result<String> {
    let terms = search_terms(request);
    let filter = if terms.is_empty() {
        ""
    } else {
        "AND watch_transcript_search MATCH ?2"
    };
    let comparison = request.split(|c: char| !c.is_alphanumeric()).any(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "compare"
                | "comparison"
                | "contrast"
                | "differences"
                | "similarities"
                | "versus"
                | "vs"
        )
    });
    let named = named_sources(conn, project, request)?;
    let order = if comparison {
        "slot, named DESC, score IS NULL, score"
    } else {
        "score IS NULL, slot, named DESC, score"
    };
    let sql = format!(
        "WITH matches AS MATERIALIZED (
             SELECT rowid, rank FROM watch_transcript_search
             WHERE video IN (SELECT video FROM watch_project_videos WHERE project = ?1) {filter}
         ), ranked AS (
             SELECT s.video, s.body, v.card, v.rowid AS source_order, s.rowid AS chunk_order,
                 m.rank AS score,
                 v.video IN (SELECT value FROM json_each(?3)) AS named,
                 row_number() OVER (PARTITION BY s.video ORDER BY m.rank IS NULL, m.rank, s.rowid) AS slot
             FROM watch_transcript_search s
             JOIN watch_project_videos v ON v.video = s.video AND v.project = ?1
             LEFT JOIN matches m ON m.rowid = s.rowid
         )
         SELECT video, body, card FROM ranked
         ORDER BY (named AND slot = 1) DESC, {order}, source_order, chunk_order LIMIT 8"
    );
    let mut stmt = conn.prepare(&sql)?;
    let hits = stmt
        .query_map(params![project, terms, named], read_excerpt)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(hits.join("\n\n"))
}

fn read_excerpt(row: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    let video: String = row.get(0)?;
    let body: String = row.get(1)?;
    let card: String = row.get(2)?;
    let title = serde_json::from_str::<VideoCard>(&card)
        .map(|card| card.title)
        .unwrap_or_default();
    let title = title.lines().collect::<Vec<_>>().join(" ");
    Ok(format!("Video {video}: {title}\n{body}"))
}

pub(super) async fn answer(
    db_path: PathBuf,
    config: &crate::summary::SummaryConfig,
    project: String,
    history: &[db::ChatMessage],
    request: &str,
    progress: &mut (dyn FnMut(&str) + Send),
) -> Result<String, String> {
    let context = tokio::task::spawn_blocking({
        let request = request.to_owned();
        move || {
            let conn =
                Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .map_err(|_| "Couldn’t open the transcript index.")?;
            excerpts(&conn, &project, &request).map_err(|_| "Couldn’t search project transcripts.")
        }
    })
    .await
    .map_err(|_| "Project search stopped.")??;
    if context.is_empty() {
        return Err("Add a video with captions to this project first.".into());
    }
    crate::summary::project_chat(config, &context, history, request, progress).await
}

impl App {
    pub(super) fn queue_transcript_index(&mut self, id: &str, label: &str, text: &str) {
        if self.projects.indexing.insert(id.to_owned()) {
            index_background(
                self.db_path.clone(),
                self.tx.clone(),
                self.ctx.clone(),
                id.to_owned(),
                label.to_owned(),
                text.to_owned(),
            );
        }
    }

    pub(super) fn request_transcript(&mut self, id: &str, retry: bool) {
        match self.transcripts.get(id) {
            Some(Load::Loading) => return,
            Some(Load::Ready(transcript)) => {
                if retry && !self.projects.indexing.contains(id) {
                    let (label, text) = (transcript.label.clone(), transcript.stamped.clone());
                    self.queue_transcript_index(id, &label, &text);
                }
                return;
            }
            Some(Load::Failed(_)) if !retry => return,
            _ => {}
        }
        if !retry {
            let cached = self
                .with_db(|conn| {
                    conn.query_row(
                        "SELECT label, body FROM watch_transcripts WHERE video = ?1",
                        [id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .optional()
                    .ok()
                    .flatten()
                })
                .flatten();
            if let Some((label, text)) = cached {
                self.transcripts
                    .insert(id.to_owned(), Load::Ready(TranscriptView::new(label, text)));
                return;
            }
        }
        let youtube = self.youtube.clone();
        let id = id.to_owned();
        self.transcripts.insert(id.clone(), Load::Loading);
        self.spawn(async move {
            let result = youtube.transcript_with_track(&id).await;
            Msg::Transcript(id, result)
        });
    }

    pub(super) fn chat_thread_picker(&mut self, ui: &mut Ui, scope: &str) -> String {
        if !self.projects.thread_lists.contains_key(scope) {
            let threads = self
                .with_db(|conn| -> rusqlite::Result<Vec<(String, String)>> {
                    conn.prepare(
                        "SELECT id, name FROM watch_chat_threads WHERE scope = ?1 ORDER BY rowid",
                    )?
                    .query_map([scope], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
                })
                .and_then(Result::ok)
                .unwrap_or_default();
            self.projects.thread_lists.insert(scope.to_owned(), threads);
        }
        let threads = &self.projects.thread_lists[scope];
        let chosen = self
            .projects
            .chosen_threads
            .entry(scope.to_owned())
            .or_insert_with(|| scope.to_owned());
        ui.horizontal_wrapped(|ui| {
            let name = threads
                .iter()
                .find(|(id, _)| id == chosen)
                .map_or("Default chat", |(_, name)| name);
            egui::ComboBox::from_id_salt(("chat-thread", scope))
                .selected_text(name)
                .show_ui(ui, |ui| {
                    ui.selectable_value(chosen, scope.to_owned(), "Default chat");
                    for (id, name) in threads {
                        ui.selectable_value(chosen, id.clone(), name);
                    }
                });
        });
        if ui.button("New chat").clicked() {
            let id = format!("chat:{}", uuid::Uuid::new_v4());
            let name = format!("Chat {}", threads.len() + 2);
            if matches!(
                self.with_db(|conn| conn.execute(
                    "INSERT INTO watch_chat_threads VALUES (?1, ?2, ?3)",
                    params![id, scope, name],
                )),
                Some(Ok(_))
            ) {
                self.projects.chosen_threads.insert(scope.to_owned(), id);
                self.projects.thread_lists.remove(scope);
            }
        }
        self.projects
            .chosen_threads
            .get(scope)
            .cloned()
            .unwrap_or_else(|| scope.to_owned())
    }

    pub(super) fn project_card(&self, project: &str, video: &str) -> Option<VideoCard> {
        self.with_db(|conn| {
            conn.query_row(
                "SELECT card FROM watch_project_videos WHERE project = ?1 AND video = ?2",
                params![project, video],
                |row| row.get::<_, String>(0),
            )
        })
        .and_then(Result::ok)
        .and_then(|card| serde_json::from_str(&card).ok())
    }

    fn cached_project_names(&mut self) -> Arc<Vec<(String, String)>> {
        if self.projects.names.is_none() {
            let names = self
                .with_db(project_names)
                .and_then(Result::ok)
                .unwrap_or_default();
            self.projects.names = Some(Arc::new(names));
        }
        self.projects.names.clone().unwrap_or_default()
    }

    fn cached_project_details(&mut self, project: &str) -> Arc<ProjectDetails> {
        if let Some((id, details)) = &self.projects.details {
            if id == project {
                return details.clone();
            }
        }
        let details = Arc::new(
            self.with_db(|conn| project_details(conn, project))
                .and_then(Result::ok)
                .unwrap_or_default(),
        );
        self.projects.details = Some((project.to_owned(), details.clone()));
        details
    }

    fn watch_chat_memberships(&mut self, video: &str) -> Arc<Vec<(String, String)>> {
        if let Some(memberships) = self.projects.memberships.get(video) {
            return memberships.clone();
        }
        let memberships = Arc::new(self.with_db(|conn| -> rusqlite::Result<Vec<(String, String)>> {
            conn.prepare("SELECT p.id, p.name FROM watch_projects p JOIN watch_project_videos v ON p.id = v.project WHERE v.video = ?1 ORDER BY p.name")?
                .query_map([video], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
        }).and_then(Result::ok).unwrap_or_default());
        self.projects
            .memberships
            .insert(video.to_owned(), memberships.clone());
        memberships
    }

    pub(super) fn watch_chat_scope(&mut self, video: &str) -> String {
        let memberships = self.watch_chat_memberships(video);
        self.projects
            .watch_project
            .as_deref()
            .filter(|project| memberships.iter().any(|(id, _)| id == project))
            .unwrap_or(video)
            .to_owned()
    }

    pub(super) fn watch_chat_project(&mut self, ui: &mut Ui, video: &str) -> Option<String> {
        let memberships = self.watch_chat_memberships(video);
        if !memberships
            .iter()
            .any(|(id, _)| Some(id) == self.projects.watch_project.as_ref())
        {
            self.projects.watch_project = None;
        }
        if !memberships.is_empty() {
            let current = memberships
                .iter()
                .find(|(id, _)| Some(id) == self.projects.watch_project.as_ref())
                .map_or("This video", |(_, name)| name);
            egui::ComboBox::from_id_salt("watch-chat-project")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.projects.watch_project, None, "This video");
                    for (id, name) in memberships.iter() {
                        ui.selectable_value(
                            &mut self.projects.watch_project,
                            Some(id.clone()),
                            name,
                        );
                    }
                });
        }
        self.projects.watch_project.clone()
    }

    /// The Projects part of the watch page's save menu: each project with Add
    /// or Remove for this video, and a field that makes a new one with the
    /// video in it. The list scrolls within `height`, so the playlists under
    /// it keep their room. With no `height` for even one row, as in a short
    /// window, it is one Projects button that opens all of it beside the menu.
    pub(super) fn project_picker_panel(&mut self, ui: &mut Ui, card: &VideoCard, compact: bool, height: f32) {
        if height <= 0.0 {
            ui.menu_button("Projects", |ui| {
                ui.set_width(BOOKMARK_MENU_WIDTH);
                self.project_rows(ui, card, BOOKMARK_PROJECTS_HEIGHT);
            });
            return;
        }
        if !compact {
            ui.label(RichText::new("Projects").font(t::semibold(13.0)));
        }
        self.project_rows(ui, card, height);
    }

    /// The projects with Add or Remove, in a list that scrolls within
    /// `height`, and the field that makes a new one with the video in it.
    fn project_rows(&mut self, ui: &mut Ui, card: &VideoCard, height: f32) {
        let names = self.cached_project_names();
        let memberships = self.watch_chat_memberships(&card.id);
        let mut toggle: Option<(String, bool)> = None;
        if names.is_empty() {
            ui.label(RichText::new("No projects yet. Create one below.").size(12.0).color(t::dim_2()));
        }
        egui::ScrollArea::vertical()
            .id_salt("save-menu-projects")
            // Both: egui would otherwise scroll no shorter than 64 points,
            // more than this list may have.
            .max_height(height)
            .min_scrolled_height(height)
            .show(ui, |ui| {
                for (id, name) in names.iter() {
                    let inside = memberships.iter().any(|(member, _)| member == id);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if t::quiet_button_wide(ui, if inside { "Remove" } else { "Add" }, 84.0).clicked() {
                                toggle = Some((id.clone(), inside));
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                t::cut_label(ui, RichText::new(name).size(14.0));
                            });
                        });
                    });
                }
            });
        let mut create = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                create = t::quiet_button(ui, "Create & add").clicked();
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.projects.menu_name)
                        .hint_text(RichText::new("New project name").color(t::dim_2()))
                        .desired_width(f32::INFINITY)
                        .margin(t::FIELD_MARGIN),
                );
                create |= field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            });
        });

        let name = self.projects.menu_name.trim().to_owned();
        if create && !name.is_empty() {
            let id = format!("project:{}", uuid::Uuid::new_v4());
            let made = self.with_db(|conn| {
                conn.execute("INSERT INTO watch_projects VALUES (?1, ?2)", params![id, name])
            });
            if matches!(made, Some(Ok(_))) {
                self.projects.menu_name.clear();
                toggle = Some((id, false));
            } else {
                self.toast("Couldn’t create the project");
            }
        }
        let Some((project, inside)) = toggle else { return };
        if inside {
            let removed = self.with_db(|conn| {
                conn.execute(
                    "DELETE FROM watch_project_videos WHERE project = ?1 AND video = ?2",
                    params![project, card.id],
                )
            });
            if matches!(removed, Some(Ok(_))) {
                self.projects.invalidate_projects();
                self.toast("Removed from the project");
            } else {
                self.toast("Couldn’t update the project");
            }
        } else {
            self.insert_project_video(&project, card);
        }
    }

    /// Puts a video in a project and starts reading its captions, which the
    /// project's chat answers from.
    fn insert_project_video(&mut self, project: &str, card: &VideoCard) {
        let Ok(card_json) = serde_json::to_string(card) else { return };
        let added = self.with_db(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO watch_project_videos VALUES (?1, ?2, ?3)",
                params![project, card.id, card_json],
            )
        });
        if matches!(added, Some(Ok(_))) {
            self.projects.invalidate_projects();
            self.request_transcript(&card.id, true);
            self.toast("Video added to project");
        } else {
            self.toast("Couldn’t update the project");
        }
    }

    pub(super) fn add_video_to_project(&mut self, ui: &mut Ui, card: &VideoCard) {
        let mut project = None;
        ui.menu_button("Add to project", |ui| {
            let names = self.cached_project_names();
            for (id, name) in names.iter() {
                if ui.button(name).clicked() {
                    project = Some(id.clone());
                    ui.close();
                }
            }
            if ui.link("Manage projects").clicked() {
                self.navigate(Route::Projects);
                ui.close();
            }
        });
        if let Some(project) = project {
            self.insert_project_video(&project, card);
        }
    }

    pub(super) fn view_projects(&mut self, ui: &mut Ui) {
        t::h1(ui, "Projects");
        let names = self.cached_project_names();
        ui.horizontal_wrapped(|ui| {
            for (id, name) in names.iter() {
                if ui
                    .selectable_label(self.projects.active.as_ref() == Some(id), name)
                    .clicked()
                {
                    self.projects.active = Some(id.clone());
                    self.projects.name = name.clone();
                    self.projects.delete_armed = false;
                }
            }
            if ui.button("New project").clicked() {
                self.projects.active = None;
                self.projects.name.clear();
                self.projects.delete_armed = false;
            }
        });
        let active = self.projects.active.clone();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.projects.name)
                    .hint_text("Project name")
                    .margin(t::FIELD_MARGIN),
            );
            let label = if active.is_some() {
                "Rename"
            } else {
                "Create project"
            };
            if ui.button(label).clicked() {
                let name = self.projects.name.trim().to_owned();
                if !name.is_empty() {
                    let id = active
                        .clone()
                        .unwrap_or_else(|| format!("project:{}", uuid::Uuid::new_v4()));
                    if matches!(
                        self.with_db(|conn| conn.execute(
                            "INSERT OR REPLACE INTO watch_projects VALUES (?1, ?2)",
                            params![id, name],
                        )),
                        Some(Ok(_))
                    ) {
                        self.projects.active = Some(id);
                        self.projects.invalidate_projects();
                    }
                }
            }
        });
        let Some(project) = active else { return };
        ui.separator();
        ui.heading("Sources");
        let details = self.cached_project_details(&project);
        for (card, indexed) in &details.sources {
            let indexed = *indexed;
            ui.horizontal_wrapped(|ui| {
                if ui.link(&card.title).clicked() {
                    self.open_video_at(card, None);
                }
                match self.transcripts.get(&card.id) {
                    Some(Load::Loading) => {
                        ui.label("Loading captions…");
                    }
                    Some(Load::Failed(error)) => {
                        ui.label(error);
                    }
                    _ if indexed => {
                        ui.label("Indexed");
                    }
                    _ => {
                        ui.label("Indexing…");
                    }
                }
                if !indexed && !self.projects.indexing.contains(&card.id) {
                    if self.transcripts.get(&card.id).is_none()
                        || ui
                            .button(
                                if matches!(self.transcripts.get(&card.id), Some(Load::Ready(_))) {
                                    "Retry indexing"
                                } else {
                                    "Retry captions"
                                },
                            )
                            .clicked()
                    {
                        self.request_transcript(&card.id, true);
                    }
                }
                if ui.button("Remove").clicked() {
                    if matches!(
                        self.with_db(|conn| conn.execute(
                            "DELETE FROM watch_project_videos WHERE project = ?1 AND video = ?2",
                            params![project, card.id],
                        )),
                        Some(Ok(_))
                    ) {
                        self.projects.invalidate_projects();
                    }
                }
            });
        }
        ui.separator();
        ui.heading("Project chat");
        self.watch_chat(ui, None, Some(&project));
        ui.separator();
        ui.heading("Saved drafts");
        for (index, draft) in details.drafts.iter().enumerate() {
            ui.collapsing(format!("Draft {}", index + 1), |ui| {
                ui.add(egui::Label::new(draft).selectable(true));
                if ui.button("Copy draft").clicked() {
                    ui.ctx().copy_text(draft.clone());
                }
            });
        }
        let label = if self.projects.delete_armed {
            "Confirm delete project"
        } else {
            "Delete project"
        };
        if ui.button(label).clicked() {
            if self.projects.delete_armed {
                self.delete_project(&project);
            } else {
                self.projects.delete_armed = true;
            }
        }
    }

    fn delete_project(&mut self, project: &str) {
        let result = self.with_db(|conn| -> rusqlite::Result<Vec<String>> {
            let tx = conn.unchecked_transaction()?;
            let mut ids: Vec<String> = tx
                .prepare("SELECT id FROM watch_chat_threads WHERE scope = ?1")?
                .query_map([project], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            ids.push(project.to_owned());
            for id in &ids {
                db::clear_chat(&tx, id)?;
            }
            tx.execute("DELETE FROM watch_chat_threads WHERE scope = ?1", [project])?;
            tx.execute(
                "DELETE FROM watch_project_videos WHERE project = ?1",
                [project],
            )?;
            tx.execute(
                "DELETE FROM watch_project_drafts WHERE project = ?1",
                [project],
            )?;
            tx.execute("DELETE FROM watch_projects WHERE id = ?1", [project])?;
            tx.commit()?;
            Ok(ids)
        });
        if let Some(Ok(ids)) = result {
            for id in ids {
                self.stop_chat(&id);
                self.chat_drafts.remove(&id);
                self.chat_failed.remove(&id);
                self.chat_partial.remove(&id);
            }
            self.projects.invalidate_projects();
            self.projects.active = None;
            self.projects.delete_armed = false;
            self.projects.name.clear();
            self.projects.chosen_threads.remove(project);
            self.projects.thread_lists.remove(project);
            if self.projects.watch_project.as_deref() == Some(project) {
                self.projects.watch_project = None;
            }
            self.chat_for.clear();
            self.ai_prompt.clear();
        } else {
            self.toast("Couldn’t delete the project");
        }
    }

    pub(super) fn chat_source_links(
        &self,
        ui: &mut Ui,
        content: &str,
        card: Option<&VideoCard>,
        project: Option<&str>,
    ) -> Option<(String, u64)> {
        for citation in content
            .split('[')
            .skip(1)
            .filter_map(|part| part.split_once(']').map(|(citation, _)| citation))
            .take(24)
        {
            let (source, stamp) = citation.split_once('@').map_or(
                (card.map(|card| card.id.as_str()), citation),
                |(source, stamp)| (Some(source), stamp),
            );
            let Some(source) = source.filter(|id| unlistd_youtube::is_video_id(id)) else {
                continue;
            };
            let Some(seconds) = stamp_seconds(stamp) else {
                continue;
            };
            let is_source = if project.is_some() {
                citation.contains('@')
            } else {
                card.is_some_and(|card| card.id == source)
                    && self
                        .transcripts
                        .get(source)
                        .and_then(Load::ready)
                        .is_some_and(|transcript| {
                            transcript.cues.iter().any(|cue| cue.seconds == seconds)
                        })
            };
            if is_source && ui.link(stamp).clicked() {
                return Some((source.to_owned(), seconds));
            }
        }
        None
    }
}

pub(super) fn stamp_seconds(stamp: &str) -> Option<u64> {
    if !matches!(stamp.split(':').count(), 2 | 3) {
        return None;
    }
    stamp.split(':').try_fold(0_u64, |seconds, part| {
        seconds.checked_mul(60)?.checked_add(part.parse().ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_retrieval_excludes_other_projects_and_replaced_sources() {
        let conn = Connection::open_in_memory().unwrap();
        db::init(&conn).unwrap();
        for (project, id) in [("one", "abcdefghijk"), ("two", "ABCDEFGHIJK")] {
            let card = App::stored_card(id, project, "", "", 0);
            conn.execute(
                "INSERT INTO watch_project_videos VALUES (?1, ?2, ?3)",
                params![project, id, serde_json::to_string(&card).unwrap()],
            )
            .unwrap();
        }
        replace_transcript(
            &conn,
            "abcdefghijk",
            "English",
            "[0:12] Telescope first edition",
        )
        .unwrap();
        replace_transcript(&conn, "ABCDEFGHIJK", "English", "[0:34] Telescope private").unwrap();
        replace_transcript(
            &conn,
            "abcdefghijk",
            "English",
            "[0:21] Telescope second edition",
        )
        .unwrap();
        let found = excerpts(&conn, "one", "telescope?").unwrap();
        assert!(found.contains("[0:21] Telescope second edition"));
        assert!(!found.contains("first edition"));
        assert!(!found.contains("private"));
        conn.execute("DELETE FROM watch_project_videos WHERE project = 'one'", [])
            .unwrap();
        assert!(excerpts(&conn, "one", "telescope").unwrap().is_empty());
    }

    #[test]
    fn project_context_includes_both_videos_with_or_without_keyword_hits() {
        let conn = Connection::open_in_memory().unwrap();
        db::init(&conn).unwrap();
        for id in ["abcdefghijk", "ABCDEFGHIJK"] {
            let card = App::stored_card(id, id, "", "", 0);
            conn.execute(
                "INSERT INTO watch_project_videos VALUES ('project', ?1, ?2)",
                params![id, serde_json::to_string(&card).unwrap()],
            )
            .unwrap();
        }
        let long = (0..160)
            .map(|i| format!("[0:12] Telescope example {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        replace_transcript(&conn, "abcdefghijk", "English", &long).unwrap();
        replace_transcript(&conn, "ABCDEFGHIJK", "English", "[0:34] Microscope").unwrap();

        for request in [
            "Compare these two videos",
            "Compare telescope and microscope",
        ] {
            let context = excerpts(&conn, "project", request).unwrap();
            assert!(context.contains("[0:12] Telescope"));
            assert!(context.contains("[0:34] Microscope"));
            assert_eq!(context.matches("Video ").count(), 8);
        }
    }

    #[test]
    fn focused_project_question_keeps_matches_before_unrelated_sources() {
        let conn = Connection::open_in_memory().unwrap();
        db::init(&conn).unwrap();
        for number in 0..8 {
            let id = format!("video{number:06}");
            let card = App::stored_card(&id, &id, "", "", 0);
            conn.execute(
                "INSERT INTO watch_project_videos VALUES ('project', ?1, ?2)",
                params![id, serde_json::to_string(&card).unwrap()],
            )
            .unwrap();
            let transcript = if number == 0 {
                (0..64)
                    .map(|line| format!("[0:12] Telescope optics {line}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                "[0:20] Unrelated microscope".to_owned()
            };
            replace_transcript(&conn, &id, "English", &transcript).unwrap();
        }
        let context = excerpts(&conn, "project", "How do telescope optics work?").unwrap();
        assert_eq!(context.matches("Video video000000:").count(), 4);
        assert_eq!(context.matches("Video ").count(), 8);
    }

    #[test]
    fn comparison_keeps_named_videos_when_the_titles_are_missing_from_captions() {
        let conn = Connection::open_in_memory().unwrap();
        db::init(&conn).unwrap();
        for number in 0..10 {
            let id = format!("video{number:06}");
            let title = match number {
                8 => "The Red Engine",
                9 => "The Blue Engine",
                _ => "Other video",
            };
            let card = App::stored_card(&id, title, "", "", 0);
            conn.execute(
                "INSERT INTO watch_project_videos VALUES ('project', ?1, ?2)",
                params![id, serde_json::to_string(&card).unwrap()],
            )
            .unwrap();
            let text = if number == 9 {
                "[0:34] The Blue Engine
"
                .repeat(160)
            } else {
                "[0:12] Start the motor".to_owned()
            };
            replace_transcript(&conn, &id, "English", &text).unwrap();
        }
        for prompt in [
            "Compare ‘The Blue Engine’ vs. THE RED ENGINE",
            "How does The Blue Engine differ from The Red Engine?",
        ] {
            let context = excerpts(&conn, "project", prompt).unwrap();
            assert!(context.contains("Video video000008: The Red Engine"));
            assert!(context.contains("Video video000009: The Blue Engine"));
            assert_eq!(context.matches("Video ").count(), 8);
        }
    }

    #[test]
    fn transcript_cursor_offsets_count_unicode_characters() {
        let transcript = TranscriptView::new("Japanese".into(), "[0:01] 東京\n[1:02] café".into());
        assert_eq!(transcript.plain, "東京\ncafé\n");
        assert_eq!(transcript.cues[1].offset, 3);
        assert_eq!(transcript.cues[1].seconds, 62);
    }
}
