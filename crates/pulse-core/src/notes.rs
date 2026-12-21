//! Notes service API: CRUD with tags and folders, FTS5 search, cross-module links, rendering,
//! zip export. The FTS index is a standalone table kept in step here, inside each write's
//! transaction (D18): soft delete removes the row, restore puts it back.

use crate::db::{Op, Source, log_change, new_id, now_utc};
use crate::markdown;
use crate::{Db, Error};
use pulse_types::{
    EntityKind, Facet, LinkedEntity, Note, NoteDetail, NoteFacets, NoteFilter, NoteInput, NoteSort,
    NoteSummary, SearchHit,
};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::{HashMap, HashSet};
use std::io::Write;

const MAX_TITLE: usize = 200;
const MAX_BODY_BYTES: usize = 1_000_000;
const MAX_FOLDER: usize = 60;
const MAX_TAG: usize = 32;
const MAX_TAGS: usize = 20;
/// Tag names in list queries are joined with this (ASCII unit separator, can't be in a tag).
const SEP: char = '\u{1f}';

/// Trust boundary for every note write (UI, import, and later Wren).
pub fn validate(input: &NoteInput) -> Result<NoteInput, Error> {
    let title = input.title.trim().to_string();
    if title.chars().count() > MAX_TITLE {
        return Err(Error::Invalid(format!(
            "Keep the title under {MAX_TITLE} characters."
        )));
    }
    if input.body_md.len() > MAX_BODY_BYTES {
        return Err(Error::Invalid("This note is too long (1 MB limit).".into()));
    }
    if title.is_empty() && input.body_md.trim().is_empty() {
        return Err(Error::Invalid("Write a title or some text.".into()));
    }
    let folder = match input.folder.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(f) => {
            if f.chars().count() > MAX_FOLDER
                || f.chars().any(|c| c.is_control() || c == '/' || c == '\\')
            {
                return Err(Error::Invalid(format!(
                    "Folder names are up to {MAX_FOLDER} characters, without / or \\."
                )));
            }
            Some(f.to_string())
        }
    };
    let mut tags: Vec<String> = Vec::new();
    for t in &input.tags {
        let t = t.trim().trim_start_matches('#').to_lowercase();
        if t.is_empty() {
            continue;
        }
        if t.chars().count() > MAX_TAG
            || !t
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/'))
        {
            return Err(Error::Invalid(format!(
                "Tags are up to {MAX_TAG} letters, digits, - _ or /: {t:?}"
            )));
        }
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    if tags.len() > MAX_TAGS {
        return Err(Error::Invalid(format!("Up to {MAX_TAGS} tags per note.")));
    }
    tags.sort();
    Ok(NoteInput {
        title,
        body_md: input.body_md.clone(),
        folder,
        pinned: input.pinned,
        tags,
    })
}

/// User text → FTS5 query. Each word becomes a quoted phrase (so `"`, `-`, `AND(`, `*` are
/// literal, never syntax) and the last one a prefix, for search-as-you-type.
pub fn fts_query(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(format!("{}*", words.join(" ")))
}

pub(crate) fn fts_put(tx: &Transaction, id: &str, title: &str, body: &str) -> Result<(), Error> {
    fts_del(tx, id)?;
    tx.execute(
        "INSERT INTO notes_fts (note_id, title, body) VALUES (?1, ?2, ?3)",
        params![id, title, body],
    )?;
    Ok(())
}

pub(crate) fn fts_del(tx: &Transaction, id: &str) -> Result<(), Error> {
    tx.execute("DELETE FROM notes_fts WHERE note_id = ?1", [id])?;
    Ok(())
}

fn set_tags(
    tx: &Transaction,
    note_id: &str,
    tags: &[String],
    now: &str,
    source: Source,
) -> Result<(), Error> {
    let mut wanted = HashSet::new();
    for name in tags {
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM tags WHERE name = ?1 AND deleted_at IS NULL",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        let tag_id = match existing {
            Some(id) => id,
            None => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO tags (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
                    params![id, name, now],
                )?;
                log_change(tx, "tags", &id, Op::Insert, source)?;
                id
            }
        };
        wanted.insert(tag_id);
    }
    let current: Vec<(String, String)> = tx
        .prepare("SELECT id, tag_id FROM note_tags WHERE note_id = ?1 AND deleted_at IS NULL")?
        .query_map([note_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let have: HashSet<&String> = current.iter().map(|(_, t)| t).collect();
    for (nt_id, tag_id) in &current {
        if !wanted.contains(tag_id) {
            tx.execute(
                "UPDATE note_tags SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![nt_id, now],
            )?;
            log_change(tx, "note_tags", nt_id, Op::Delete, source)?;
        }
    }
    for tag_id in wanted.iter().filter(|t| !have.contains(t)) {
        let id = new_id();
        tx.execute(
            "INSERT INTO note_tags (id, note_id, tag_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, note_id, tag_id, now],
        )?;
        log_change(tx, "note_tags", &id, Op::Insert, source)?;
    }
    Ok(())
}

fn split_tags(s: Option<String>) -> Vec<String> {
    let mut v: Vec<String> = s
        .map(|s| s.split(SEP).map(str::to_string).collect())
        .unwrap_or_default();
    v.sort();
    v
}

const TAGS_SUBQUERY: &str =
    "(SELECT group_concat(t.name, char(31)) FROM note_tags nt JOIN tags t ON t.id = nt.tag_id
     WHERE nt.note_id = n.id AND nt.deleted_at IS NULL)";

/// A file or folder name that is safe on Android, Linux and Windows.
fn safe_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut name: String = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| c == '.' || c == ' ')
        .chars()
        .take(80)
        .collect();
    name = name.trim_end_matches(['.', ' ']).to_string();
    if name.is_empty() {
        return "Untitled".into();
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        name.push('_');
    }
    name
}

impl Db {
    pub fn create_note(&mut self, input: &NoteInput, source: Source) -> Result<Note, Error> {
        let n = validate(input)?;
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO notes (id, title, body_md, folder, pinned, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![id, n.title, n.body_md, n.folder, n.pinned, now],
        )?;
        log_change(&tx, "notes", &id, Op::Insert, source)?;
        set_tags(&tx, &id, &n.tags, &now, source)?;
        fts_put(&tx, &id, &n.title, &n.body_md)?;
        tx.commit()?;
        self.note(&id)
    }

    pub fn update_note(
        &mut self,
        id: &str,
        input: &NoteInput,
        source: Source,
    ) -> Result<Note, Error> {
        let n = validate(input)?;
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE notes SET title = ?2, body_md = ?3, folder = ?4, pinned = ?5, updated_at = ?6 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, n.title, n.body_md, n.folder, n.pinned, now],
        )?;
        if changed == 0 {
            return Err(Error::NotFound("note"));
        }
        log_change(&tx, "notes", id, Op::Update, source)?;
        set_tags(&tx, id, &n.tags, &now, source)?;
        fts_put(&tx, id, &n.title, &n.body_md)?;
        tx.commit()?;
        self.note(id)
    }

    pub fn set_note_pinned(&mut self, id: &str, pinned: bool, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE notes SET pinned = ?2, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, pinned, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("note"));
        }
        log_change(&tx, "notes", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Soft delete. Links and tags stay, so restore brings everything back.
    pub fn delete_note(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE notes SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now],
        )?;
        if n == 0 {
            return Err(Error::NotFound("note"));
        }
        fts_del(&tx, id)?;
        log_change(&tx, "notes", id, Op::Delete, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn restore_note(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT title, body_md FROM notes WHERE id = ?1 AND deleted_at IS NOT NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (title, body) = row.ok_or(Error::NotFound("note"))?;
        tx.execute(
            "UPDATE notes SET deleted_at = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_utc()],
        )?;
        fts_put(&tx, id, &title, &body)?;
        log_change(&tx, "notes", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn note(&self, id: &str) -> Result<Note, Error> {
        self.conn
            .query_row(
                &format!(
                    "SELECT n.id, n.title, n.body_md, n.folder, n.pinned, n.created_at, n.updated_at, {TAGS_SUBQUERY}
                     FROM notes n WHERE n.id = ?1 AND n.deleted_at IS NULL"
                ),
                [id],
                |r| {
                    Ok(Note {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        body_md: r.get(2)?,
                        folder: r.get(3)?,
                        pinned: r.get(4)?,
                        created_at: r.get(5)?,
                        updated_at: r.get(6)?,
                        tags: split_tags(r.get(7)?),
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound("note"))
    }

    /// Wiki-link resolution. Names aren't unique: the first habit in list order wins, and
    /// for notes the oldest note with that title (D19).
    fn resolve(&self, kind: EntityKind, name: &str) -> Option<String> {
        let sql = match kind {
            EntityKind::Habit => {
                "SELECT id FROM habits WHERE deleted_at IS NULL AND name = ?1 COLLATE NOCASE ORDER BY archived_at IS NOT NULL, sort, created_at LIMIT 1"
            }
            EntityKind::Note => {
                "SELECT id FROM notes WHERE deleted_at IS NULL AND title = ?1 COLLATE NOCASE ORDER BY created_at LIMIT 1"
            }
            _ => return None,
        };
        self.conn
            .query_row(sql, [name], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn render_markdown(&self, md: &str) -> String {
        markdown::render(md, &|k, name| self.resolve(k, name))
    }

    pub fn note_detail(&self, id: &str) -> Result<NoteDetail, Error> {
        let note = self.note(id)?;
        let html = self.render_markdown(&note.body_md);
        let links = self.links_of_note(id)?;
        Ok(NoteDetail { note, html, links })
    }

    pub fn list_notes(&self, filter: &NoteFilter) -> Result<Vec<NoteSummary>, Error> {
        let order = match filter.sort {
            NoteSort::Updated => "n.updated_at DESC",
            NoteSort::Created => "n.created_at DESC",
            NoteSort::Title => "n.title COLLATE NOCASE, n.updated_at DESC",
        };
        // shortcut: loads every matching note's first 600 bytes; page the list past ~10k notes.
        let sql = format!(
            "SELECT n.id, n.title, substr(n.body_md, 1, 600), n.folder, n.pinned, n.updated_at, {TAGS_SUBQUERY}
             FROM notes n
             WHERE n.deleted_at IS NULL
               AND (?1 IS NULL OR n.folder = ?1)
               AND (?2 IS NULL OR EXISTS (SELECT 1 FROM note_tags nt JOIN tags t ON t.id = nt.tag_id
                    WHERE nt.note_id = n.id AND nt.deleted_at IS NULL AND t.name = ?2))
             ORDER BY n.pinned DESC, {order}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![filter.folder, filter.tag], |r| {
                let body: String = r.get(2)?;
                Ok(NoteSummary {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    excerpt: markdown::excerpt(&body, 140),
                    folder: r.get(3)?,
                    pinned: r.get(4)?,
                    updated_at: r.get(5)?,
                    tags: split_tags(r.get(6)?),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn search_notes(&self, q: &str, limit: u32) -> Result<Vec<SearchHit>, Error> {
        let Some(query) = fts_query(q) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT n.id,
                    highlight(notes_fts, 1, char(2), char(3)),
                    snippet(notes_fts, 2, char(2), char(3), '…', 16),
                    n.folder, n.updated_at
             FROM notes_fts JOIN notes n ON n.id = notes_fts.note_id
             WHERE notes_fts MATCH ?1 AND n.deleted_at IS NULL
             ORDER BY bm25(notes_fts, 0.0, 10.0, 1.0)
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![query, limit.clamp(1, 200)], |r| {
                Ok(SearchHit {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    snippet: r.get(2)?,
                    folder: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn note_facets(&self) -> Result<NoteFacets, Error> {
        let facet = |sql: &str| -> Result<Vec<Facet>, Error> {
            let mut stmt = self.conn.prepare(sql)?;
            let v = stmt
                .query_map([], |r| {
                    Ok(Facet {
                        name: r.get(0)?,
                        count: r.get(1)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        };
        Ok(NoteFacets {
            folders: facet(
                "SELECT folder, count(*) FROM notes WHERE deleted_at IS NULL AND folder IS NOT NULL
                 GROUP BY folder ORDER BY folder COLLATE NOCASE",
            )?,
            tags: facet(
                "SELECT t.name, count(*) FROM tags t
                 JOIN note_tags nt ON nt.tag_id = t.id AND nt.deleted_at IS NULL
                 JOIN notes n ON n.id = nt.note_id AND n.deleted_at IS NULL
                 WHERE t.deleted_at IS NULL GROUP BY t.name ORDER BY t.name",
            )?,
        })
    }

    // ------------------------------------------------------------------ links

    /// `SELECT id, label, at` (at = recency) of live entities of a kind.
    fn label_sql(kind: EntityKind) -> &'static str {
        match kind {
            EntityKind::Habit => {
                "SELECT id, name AS label, updated_at AS at FROM habits WHERE deleted_at IS NULL"
            }
            EntityKind::Note => {
                "SELECT id, CASE WHEN title = '' THEN 'Untitled' ELSE title END AS label, updated_at AS at
                 FROM notes WHERE deleted_at IS NULL"
            }
            EntityKind::Workout => {
                "SELECT id, activity_type || ' · ' || local_date AS label, started_at AS at FROM workouts
                 WHERE deleted_at IS NULL AND merged_into IS NULL"
            }
            EntityKind::Event => {
                "SELECT id, CASE WHEN summary = '' THEN '(No title)' ELSE summary END || ' · ' || first_day AS label,
                 first_day AS at FROM events WHERE deleted_at IS NULL AND sync_state != 'pending_delete'"
            }
            EntityKind::Transaction => {
                "SELECT id, coalesce(nullif(payee, ''), nullif(note, ''), 'Transaction') || ' · ' || local_date AS label,
                 local_date || created_at AS at FROM transactions WHERE deleted_at IS NULL"
            }
            EntityKind::Meal => {
                "SELECT m.id AS id, f.name || ' · ' || m.slot || ' · ' || m.local_date AS label, m.local_date || m.created_at AS at
                 FROM meals m JOIN foods f ON f.id = m.food_id WHERE m.deleted_at IS NULL"
            }
        }
    }

    fn entity_label(&self, kind: EntityKind, id: &str) -> Result<Option<String>, Error> {
        let sql = format!(
            "SELECT label FROM ({}) WHERE id = ?1",
            Self::label_sql(kind)
        );
        Ok(self.conn.query_row(&sql, [id], |r| r.get(0)).optional()?)
    }

    /// Things a note can link to, most recent first, filtered by label (for the link picker).
    pub fn link_candidates(
        &self,
        kind: EntityKind,
        query: &str,
    ) -> Result<Vec<LinkedEntity>, Error> {
        let q = query
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let sql = format!(
            "SELECT id, label FROM ({}) WHERE label LIKE '%' || ?1 || '%' ESCAPE '\\' ORDER BY at DESC LIMIT 30",
            Self::label_sql(kind)
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st
            .query_map([q], |r| {
                Ok(LinkedEntity {
                    kind,
                    id: r.get(0)?,
                    label: Some(r.get(1)?),
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Links are stored once, from the note's side (`from_type = 'note'`), so linking from either
    /// screen can't create a duplicate.
    pub fn link_note(
        &mut self,
        note_id: &str,
        kind: EntityKind,
        target_id: &str,
        source: Source,
    ) -> Result<(), Error> {
        self.note(note_id)?;
        if kind == EntityKind::Note && target_id == note_id {
            return Err(Error::Invalid("A note can't link to itself.".into()));
        }
        if self.entity_label(kind, target_id)?.is_none() {
            return Err(Error::NotFound(kind.as_str()));
        }
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "INSERT INTO links (id, from_type, from_id, to_type, to_id, created_at, updated_at)
             VALUES (?1, 'note', ?2, ?3, ?4, ?5, ?5) ON CONFLICT DO NOTHING",
            params![id, note_id, kind.as_str(), target_id, now],
        )?;
        if n > 0 {
            log_change(&tx, "links", &id, Op::Insert, source)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn unlink_note(
        &mut self,
        note_id: &str,
        kind: EntityKind,
        target_id: &str,
        source: Source,
    ) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let ids: Vec<String> = tx
            .prepare(
                "SELECT id FROM links WHERE deleted_at IS NULL AND from_type = 'note' AND from_id = ?1 AND to_type = ?2 AND to_id = ?3",
            )?
            .query_map(params![note_id, kind.as_str(), target_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if ids.is_empty() {
            return Err(Error::NotFound("link"));
        }
        for id in ids {
            tx.execute(
                "UPDATE links SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            log_change(&tx, "links", &id, Op::Delete, source)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What a note links to, plus notes that link to it (shown as backlinks).
    pub fn links_of_note(&self, note_id: &str) -> Result<Vec<LinkedEntity>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT to_type, to_id FROM links WHERE deleted_at IS NULL AND from_type = 'note' AND from_id = ?1
             UNION
             SELECT 'note', from_id FROM links WHERE deleted_at IS NULL AND from_type = 'note' AND to_type = 'note' AND to_id = ?1
             ORDER BY 1, 2",
        )?;
        let pairs: Vec<(String, String)> = stmt
            .query_map([note_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (k, id) in pairs {
            let kind =
                EntityKind::parse(&k).ok_or_else(|| Error::Corrupt(format!("link type {k:?}")))?;
            let label = self.entity_label(kind, &id)?;
            out.push(LinkedEntity { kind, id, label });
        }
        Ok(out)
    }

    /// Notes linked to an entity (e.g. a habit's detail screen).
    pub fn notes_linked_to(&self, kind: EntityKind, id: &str) -> Result<Vec<NoteSummary>, Error> {
        let sql = format!(
            "SELECT n.id, n.title, substr(n.body_md, 1, 600), n.folder, n.pinned, n.updated_at, {TAGS_SUBQUERY}
             FROM links l JOIN notes n ON n.id = l.from_id AND n.deleted_at IS NULL
             WHERE l.deleted_at IS NULL AND l.from_type = 'note' AND l.to_type = ?1 AND l.to_id = ?2
             ORDER BY n.updated_at DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![kind.as_str(), id], |r| {
                let body: String = r.get(2)?;
                Ok(NoteSummary {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    excerpt: markdown::excerpt(&body, 140),
                    folder: r.get(3)?,
                    pinned: r.get(4)?,
                    updated_at: r.get(5)?,
                    tags: split_tags(r.get(6)?),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ------------------------------------------------------------------ export

    /// Notes as `.md` files in a zip: `Pulse notes/<folder>/<title>.md`, each with a small YAML
    /// front matter (title, tags, dates). `ids = None` exports every note.
    pub fn export_notes_zip(&self, ids: Option<&[String]>) -> Result<(Vec<u8>, u32), Error> {
        let all_ids: Vec<String> = match ids {
            Some(v) => v.to_vec(),
            None => self
                .conn
                .prepare("SELECT id FROM notes WHERE deleted_at IS NULL ORDER BY created_at")?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?,
        };
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut used: HashMap<String, u32> = HashMap::new();
        let zerr =
            |e: zip::result::ZipError| Error::Invalid(format!("Couldn't build the zip: {e}"));
        let mut count = 0;
        for id in &all_ids {
            let n = self.note(id)?;
            let dir = match &n.folder {
                Some(f) => format!("Pulse notes/{}", safe_name(f)),
                None => "Pulse notes".into(),
            };
            let stem = safe_name(&n.title);
            let key = format!("{dir}/{stem}").to_lowercase();
            let k = used.entry(key).or_insert(0);
            *k += 1;
            let file = if *k == 1 {
                format!("{dir}/{stem}.md")
            } else {
                format!("{dir}/{stem} ({k}).md")
            };
            let front = format!(
                "---\ntitle: {}\ntags: {}\ncreated: {}\nupdated: {}\n---\n\n",
                serde_json::to_string(&n.title).unwrap_or_default(),
                serde_json::to_string(&n.tags).unwrap_or_default(),
                n.created_at,
                n.updated_at
            );
            zip.start_file(file, opts).map_err(zerr)?;
            zip.write_all(front.as_bytes())
                .and_then(|_| zip.write_all(n.body_md.as_bytes()))
                .map_err(|e| Error::Invalid(format!("Couldn't build the zip: {e}")))?;
            count += 1;
        }
        let bytes = zip.finish().map_err(zerr)?.into_inner();
        Ok((bytes, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_everything() {
        assert_eq!(fts_query("  "), None);
        assert_eq!(fts_query("* - ( )"), None);
        assert_eq!(fts_query("gym plan").as_deref(), Some("\"gym\" \"plan\"*"));
        assert_eq!(
            fts_query("say \"hi").as_deref(),
            Some("\"say\" \"\"\"hi\"*")
        );
        assert_eq!(
            fts_query("AND( OR NOT").as_deref(),
            Some("\"AND(\" \"OR\" \"NOT\"*")
        );
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("../../etc/passwd"), "etc passwd");
        assert_eq!(safe_name("  "), "Untitled");
        assert_eq!(safe_name("a:b*c?"), "a b c");
        assert_eq!(safe_name("CON"), "CON_");
        assert_eq!(safe_name("com1.txt"), "com1.txt_");
        assert_eq!(safe_name("Gym plan."), "Gym plan");
        assert_eq!(safe_name(&"x".repeat(200)).len(), 80);
    }

    #[test]
    fn validation() {
        let base = NoteInput {
            title: " T ".into(),
            body_md: String::new(),
            folder: Some("  ".into()),
            pinned: false,
            tags: vec!["#Gym".into(), "gym".into(), " ".into(), "Plan/2026".into()],
        };
        let v = validate(&base).unwrap();
        assert_eq!(v.title, "T");
        assert_eq!(v.folder, None);
        assert_eq!(v.tags, vec!["gym", "plan/2026"]);
        let bad = |f: fn(&mut NoteInput)| {
            let mut n = base.clone();
            f(&mut n);
            validate(&n).is_err()
        };
        assert!(bad(|n| n.title.clear()));
        assert!(bad(|n| n.folder = Some("a/b".into())));
        assert!(bad(|n| n.tags = vec!["has space".into()]));
        assert!(bad(|n| n.tags = vec!["<b>".into()]));
        assert!(bad(|n| n.title = "x".repeat(201)));
        assert!(bad(|n| n.tags = (0..21).map(|i| format!("t{i}")).collect()));
    }
}
