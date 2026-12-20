//! Encrypted local note store (`rusqlite` + `AES-256-GCM` with key sealed by Windows DPAPI):
//! - Generates a 256-bit master key on first run, seals it with `CryptProtectData` (user-scoped DPAPI),
//!   and stores the sealed blob in `%LOCALAPPDATA%\DockNotes\master.key`.
//! - Stores notes in `%LOCALAPPDATA%\DockNotes\notes.db` with AES-256-GCM encrypted `title` and `body`
//!   (unique 96-bit random nonce prepended to each ciphertext).
//! - Supports active deck ordering (`position`), archiving (`archived`), pinning (`pinned`),
//!   8 curated note colors, search across active & archived notes, export (`.md`, `.txt`, `.docknotes.json`),
//!   and optional 1-file-per-note plain Markdown sync folder.

use crate::i18n::t;
use crate::{diag, settings, wide};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

const NONCE_LEN: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[repr(u8)]
pub enum NoteColor {
    Gold = 0,
    Coral = 1,
    Sky = 2,
    Mint = 3,
    Violet = 4,
    Amber = 5,
    Rose = 6,
    Slate = 7,
}

impl NoteColor {
    pub const ALL: [NoteColor; 8] = [
        NoteColor::Gold,
        NoteColor::Coral,
        NoteColor::Sky,
        NoteColor::Mint,
        NoteColor::Violet,
        NoteColor::Amber,
        NoteColor::Rose,
        NoteColor::Slate,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v % 8 {
            0 => NoteColor::Gold,
            1 => NoteColor::Coral,
            2 => NoteColor::Sky,
            3 => NoteColor::Mint,
            4 => NoteColor::Violet,
            5 => NoteColor::Amber,
            6 => NoteColor::Rose,
            _ => NoteColor::Slate,
        }
    }

    /// Curated archival stationery pigment (`0xRRGGBB`) for edge ticks, row index bars, and color picker.
    /// Harmonized for both warm paper (light) and deep carbon (dark) without neon/candy glare.
    pub fn accent_rgb(self) -> u32 {
        match self {
            NoteColor::Gold => 0xC8963E,   // Ochre brass
            NoteColor::Coral => 0xB8534B,  // Vermilion clay
            NoteColor::Sky => 0x4A7C9B,    // Steel cobalt
            NoteColor::Mint => 0x4E8268,   // Mineral sage
            NoteColor::Violet => 0x7A6692, // Muted plum
            NoteColor::Amber => 0xC17341,  // Burnt sienna
            NoteColor::Rose => 0xA85F75,   // Dusty rose
            NoteColor::Slate => 0x7C7A74,  // Graphite
        }
    }

    /// Subtle tinted surface color for the note editor header in dark or light mode.
    pub fn header_tint_rgb(self, light: bool) -> u32 {
        if light {
            match self {
                NoteColor::Gold => 0xF3ECE0,
                NoteColor::Coral => 0xF3E7E5,
                NoteColor::Sky => 0xE6EDF1,
                NoteColor::Mint => 0xE5EFEA,
                NoteColor::Violet => 0xECE9F1,
                NoteColor::Amber => 0xF3E9E1,
                NoteColor::Rose => 0xF2E7EB,
                NoteColor::Slate => 0xECEAE4,
            }
        } else {
            match self {
                NoteColor::Gold => 0x26221B,
                NoteColor::Coral => 0x271E1D,
                NoteColor::Sky => 0x1D2328,
                NoteColor::Mint => 0x1C2521,
                NoteColor::Violet => 0x232028,
                NoteColor::Amber => 0x27201B,
                NoteColor::Rose => 0x261E22,
                NoteColor::Slate => 0x22211F,
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Note {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub color: NoteColor,
    pub position: i32,
    pub pinned: bool,
    pub archived: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Note {
    pub fn display_title(&self) -> String {
        let trimmed = self.title.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        // Fallback to first non-empty body line stripped of Markdown markers
        for line in self.body.lines() {
            let clean = strip_markdown_inline(line).trim().to_string();
            if !clean.is_empty() {
                return clean.chars().take(36).collect();
            }
        }
        t().untitled_note.to_string()
    }

    pub fn preview_snippet(&self) -> String {
        let mut out = String::new();
        for line in self.body.lines() {
            let clean = strip_markdown_inline(line);
            let trimmed = clean.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str(" — ");
            }
            out.push_str(trimmed);
            if out.len() > 90 {
                break;
            }
        }
        if out.is_empty() {
            t().empty_body_hint.chars().take(48).collect()
        } else {
            out
        }
    }
}

pub fn strip_markdown_inline(line: &str) -> String {
    let s = line
        .trim_start_matches("# ")
        .trim_start_matches("## ")
        .trim_start_matches("### ")
        .replace("- [ ] ", "☐ ")
        .replace("- [x] ", "☑ ")
        .replace("- [X] ", "☑ ")
        .replace("**", "")
        .replace("__", "");
    s
}

struct Store {
    conn: Connection,
    cipher: Aes256Gcm,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let desc = wide("DockNotes Master AES-256-GCM Key");
        let ok = CryptProtectData(
            &in_blob,
            desc.as_ptr(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        );
        if ok == 0 || out_blob.pbData.is_null() {
            return Err("CryptProtectData failed".into());
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as HLOCAL);
        Ok(vec)
    }
}

fn dpapi_unprotect(sealed: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: sealed.len() as u32,
            pbData: sealed.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = CryptUnprotectData(
            &in_blob,
            null_mut(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        );
        if ok == 0 || out_blob.pbData.is_null() {
            return Err("CryptUnprotectData failed".into());
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as HLOCAL);
        Ok(vec)
    }
}

fn load_or_create_key(dir: &Path) -> [u8; 32] {
    let key_path = dir.join("master.key");
    if let Ok(sealed) = fs::read(&key_path) {
        if let Ok(plain) = dpapi_unprotect(&sealed) {
            if plain.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&plain);
                return key;
            }
        }
    }
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    if let Ok(sealed) = dpapi_protect(&key) {
        let _ = fs::write(&key_path, sealed);
    }
    key
}

fn encrypt_text(cipher: &Aes256Gcm, plain: &str) -> Vec<u8> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    match cipher.encrypt(nonce, plain.as_bytes()) {
        Ok(mut ct) => {
            let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
            out.extend_from_slice(&nonce_bytes);
            out.append(&mut ct);
            out
        }
        Err(_) => plain.as_bytes().to_vec(),
    }
}

fn decrypt_text(cipher: &Aes256Gcm, blob: &[u8]) -> String {
    if blob.len() < NONCE_LEN {
        return String::from_utf8_lossy(blob).into_owned();
    }
    let (nonce_bytes, ct) = blob.split_at(NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);
    match cipher.decrypt(nonce, ct) {
        Ok(pt) => String::from_utf8_lossy(&pt).into_owned(),
        Err(_) => String::from_utf8_lossy(blob).into_owned(),
    }
}

pub fn init() {
    STORE.get_or_init(|| {
        let dir = diag::app_dir().unwrap_or_else(|| PathBuf::from("."));
        let _ = fs::create_dir_all(&dir);
        let key = load_or_create_key(&dir);
        let cipher = Aes256Gcm::new_from_slice(&key).expect("AES-256-GCM key init");
        let db_path = dir.join("notes.db");
        let conn = Connection::open(&db_path)
            .or_else(|_| Connection::open_in_memory())
            .expect("open SQLite database");

        let _ = conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS notes (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 title_enc BLOB NOT NULL,
                 body_enc BLOB NOT NULL,
                 color INTEGER NOT NULL DEFAULT 0,
                 position INTEGER NOT NULL DEFAULT 0,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 archived INTEGER NOT NULL DEFAULT 0,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );",
        );

        let store = Store { conn, cipher };
        seed_welcome_notes_if_empty(&store);
        Mutex::new(store)
    });
}

fn seed_welcome_notes_if_empty(store: &Store) {
    let count: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
        .unwrap_or(0);
    if count > 0 {
        return;
    }
    let tr = t();
    let now = now_unix();
    let samples = [
        (tr.welcome_note_title, tr.welcome_note_body, NoteColor::Gold, 0),
        (tr.tips_note_title, tr.tips_note_body, NoteColor::Sky, 1),
    ];
    for (title, body, color, pos) in samples {
        let t_enc = encrypt_text(&store.cipher, title);
        let b_enc = encrypt_text(&store.cipher, body);
        let _ = store.conn.execute(
            "INSERT INTO notes (title_enc, body_enc, color, position, pinned, archived, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, ?5)",
            params![t_enc, b_enc, color as u8, pos, now],
        );
    }
}

/// Replaces the store with 6 realistic, readable English notes across the archival pigment palette.
/// Useful for screenshots, demos, or starting with curated sample content.
pub fn seed_english_demo() -> usize {
    let samples = [
        (
            "Monday standup notes",
            "- Finish taskbar menu click fix\n- Audit dark-mode hairline contrast\n- Send beta build link to Alex before 3 PM\n- Check memory footprint after 24h idle",
            NoteColor::Gold,
            true,
        ),
        (
            "Grocery list",
            "- Whole grain sourdough\n- Arabica coffee beans\n- Fresh spinach and avocado\n- Greek yogurt\n- Olive oil (cold pressed)",
            NoteColor::Mint,
            false,
        ),
        (
            "API staging endpoints",
            "Auth service: https://auth-staging.internal/v2/token\nNotes sync: https://sync-staging.internal/v1/push\nRate limit: 120 req/min per device key\nRemember to rotate client secrets on Friday",
            NoteColor::Sky,
            false,
        ),
        (
            "Reading queue",
            "- The Elements of Typographic Style — Robert Bringhurst\n- Designing Data-Intensive Applications — Ch. 7\n- Notes on the Synthesis of Form — Christopher Alexander\n- Finish article on local-first software",
            NoteColor::Violet,
            false,
        ),
        (
            "Weekend cabin trip",
            "- Confirm key lockbox code with host\n- Pack rain jacket and extra wool socks\n- Download offline maps for the north trail\n- Leave by 7:30 AM to beat highway traffic",
            NoteColor::Amber,
            false,
        ),
        (
            "Quick design reminders",
            "- Keep body text calm and unhurried\n- One strong ink rule under headers\n- Avoid pure black or pure white surfaces\n- Icons should stay quiet until hovered",
            NoteColor::Coral,
            false,
        ),
    ];

    with_store(|st| {
        let _ = st.conn.execute("DELETE FROM notes", []);
        let now = now_unix();
        for (pos, (title, body, color, pinned)) in samples.iter().enumerate() {
            let t_enc = encrypt_text(&st.cipher, title);
            let b_enc = encrypt_text(&st.cipher, body);
            let _ = st.conn.execute(
                "INSERT INTO notes (title_enc, body_enc, color, position, pinned, archived, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6)",
                params![t_enc, b_enc, *color as u8, pos as i32, i32::from(*pinned), now],
            );
        }
        samples.len()
    })
}

fn with_store<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    init();
    let mtx = STORE.get().expect("store initialized");
    let mut guard = mtx.lock().unwrap();
    f(&mut guard)
}

fn row_to_note(cipher: &Aes256Gcm, row: &rusqlite::Row) -> rusqlite::Result<Note> {
    let id: i64 = row.get(0)?;
    let title_blob: Vec<u8> = row.get(1)?;
    let body_blob: Vec<u8> = row.get(2)?;
    let color_u8: u8 = row.get(3)?;
    let position: i32 = row.get(4)?;
    let pinned: i32 = row.get(5)?;
    let archived: i32 = row.get(6)?;
    let created_at: i64 = row.get(7)?;
    let updated_at: i64 = row.get(8)?;

    Ok(Note {
        id,
        title: decrypt_text(cipher, &title_blob),
        body: decrypt_text(cipher, &body_blob),
        color: NoteColor::from_u8(color_u8),
        position,
        pinned: pinned != 0,
        archived: archived != 0,
        created_at,
        updated_at,
    })
}

/// Returns all active (non-archived) notes ordered by `position ASC, updated_at DESC`.
pub fn list_active() -> Vec<Note> {
    with_store(|st| {
        let mut stmt = match st.conn.prepare(
            "SELECT id, title_enc, body_enc, color, position, pinned, archived, created_at, updated_at
             FROM notes
             WHERE archived = 0
             ORDER BY position ASC, id ASC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let cipher = st.cipher.clone();
        stmt.query_map([], |row| row_to_note(&cipher, row))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    })
}

/// Returns all notes (active and archived) ordered by `archived ASC, position ASC, updated_at DESC`.
pub fn list_all() -> Vec<Note> {
    with_store(|st| {
        let mut stmt = match st.conn.prepare(
            "SELECT id, title_enc, body_enc, color, position, pinned, archived, created_at, updated_at
             FROM notes
             ORDER BY archived ASC, position ASC, updated_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let cipher = st.cipher.clone();
        stmt.query_map([], |row| row_to_note(&cipher, row))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    })
}

pub fn get_note(id: i64) -> Option<Note> {
    with_store(|st| {
        let cipher = st.cipher.clone();
        st.conn
            .query_row(
                "SELECT id, title_enc, body_enc, color, position, pinned, archived, created_at, updated_at
                 FROM notes WHERE id = ?1",
                params![id],
                |row| row_to_note(&cipher, row),
            )
            .ok()
    })
}

/// Creates a new note at the top of the deck (`position = 0`) and shifts existing notes down.
pub fn create_note(color: Option<NoteColor>) -> Note {
    let note = with_store(|st| {
        let active_count: i64 = st
            .conn
            .query_row("SELECT COUNT(*) FROM notes WHERE archived = 0", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        let picked_color =
            color.unwrap_or_else(|| NoteColor::from_u8((active_count as u8) % 8));
        let _ = st.conn.execute(
            "UPDATE notes SET position = position + 1 WHERE archived = 0",
            [],
        );
        let now = now_unix();
        let t_enc = encrypt_text(&st.cipher, "");
        let b_enc = encrypt_text(&st.cipher, "");
        let _ = st.conn.execute(
            "INSERT INTO notes (title_enc, body_enc, color, position, pinned, archived, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, 0, 0, ?4, ?4)",
            params![t_enc, b_enc, picked_color as u8, now],
        );
        let id = st.conn.last_insert_rowid();
        Note {
            id,
            title: String::new(),
            body: String::new(),
            color: picked_color,
            position: 0,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        }
    });
    sync_note_to_folder(&note);
    note
}

pub fn update_content(id: i64, title: &str, body: &str) {
    let updated = with_store(|st| {
        let now = now_unix();
        let t_enc = encrypt_text(&st.cipher, title);
        let b_enc = encrypt_text(&st.cipher, body);
        let _ = st.conn.execute(
            "UPDATE notes SET title_enc = ?1, body_enc = ?2, updated_at = ?3 WHERE id = ?4",
            params![t_enc, b_enc, now, id],
        );
        let cipher = st.cipher.clone();
        st.conn
            .query_row(
                "SELECT id, title_enc, body_enc, color, position, pinned, archived, created_at, updated_at
                 FROM notes WHERE id = ?1",
                params![id],
                |row| row_to_note(&cipher, row),
            )
            .ok()
    });
    if let Some(n) = updated {
        sync_note_to_folder(&n);
    }
}

pub fn set_color(id: i64, color: NoteColor) {
    with_store(|st| {
        let now = now_unix();
        let _ = st.conn.execute(
            "UPDATE notes SET color = ?1, updated_at = ?2 WHERE id = ?3",
            params![color as u8, now, id],
        );
    });
}

pub fn set_pinned(id: i64, pinned: bool) {
    with_store(|st| {
        let _ = st.conn.execute(
            "UPDATE notes SET pinned = ?1 WHERE id = ?2",
            params![i32::from(pinned), id],
        );
    });
}

pub fn set_archived(id: i64, archived: bool) {
    let note = with_store(|st| {
        let now = now_unix();
        let _ = st.conn.execute(
            "UPDATE notes SET archived = ?1, updated_at = ?2 WHERE id = ?3",
            params![i32::from(archived), now, id],
        );
        let cipher = st.cipher.clone();
        st.conn
            .query_row(
                "SELECT id, title_enc, body_enc, color, position, pinned, archived, created_at, updated_at
                 FROM notes WHERE id = ?1",
                params![id],
                |row| row_to_note(&cipher, row),
            )
            .ok()
    });
    if let Some(n) = note {
        sync_note_to_folder(&n);
    }
}

pub fn delete_note(id: i64) {
    with_store(|st| {
        let _ = st
            .conn
            .execute("DELETE FROM notes WHERE id = ?1", params![id]);
    });
    remove_note_from_sync_folder(id);
}

/// Reorders active notes according to `ordered_ids`.
pub fn reorder_active(ordered_ids: &[i64]) {
    with_store(|st| {
        for (idx, &id) in ordered_ids.iter().enumerate() {
            let _ = st.conn.execute(
                "UPDATE notes SET position = ?1 WHERE id = ?2",
                params![idx as i32, id],
            );
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchFilter {
    All,
    Active,
    Archived,
}

pub fn search(query: &str, filter: SearchFilter) -> Vec<Note> {
    let q = query.trim().to_lowercase();
    list_all()
        .into_iter()
        .filter(|n| match filter {
            SearchFilter::All => true,
            SearchFilter::Active => !n.archived,
            SearchFilter::Archived => n.archived,
        })
        .filter(|n| {
            if q.is_empty() {
                true
            } else {
                n.title.to_lowercase().contains(&q) || n.body.to_lowercase().contains(&q)
            }
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExportFormat {
    Markdown,
    PlainText,
    JsonBundle,
}

pub fn export_all(format: ExportFormat) -> Result<PathBuf, String> {
    let notes = list_all();
    let export_dir = settings::sync_folder()
        .or_else(settings::default_sync_folder)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&export_dir).map_err(|e| e.to_string())?;

    let ts = now_unix();
    let path = match format {
        ExportFormat::Markdown => {
            let p = export_dir.join(format!("DockNotes-Export-{ts}.md"));
            let mut out = String::from("# DockNotes Export\n\n");
            for n in &notes {
                let status = if n.archived { " [Archived]" } else { "" };
                out.push_str(&format!("## {}{}\n\n{}\n\n---\n\n", n.display_title(), status, n.body));
            }
            fs::write(&p, out).map_err(|e| e.to_string())?;
            p
        }
        ExportFormat::PlainText => {
            let p = export_dir.join(format!("DockNotes-Export-{ts}.txt"));
            let mut out = String::new();
            for n in &notes {
                let status = if n.archived { " (ARCHIVED)" } else { "" };
                out.push_str(&format!(
                    "=== {}{} ===\r\n{}\r\n\r\n",
                    n.display_title(),
                    status,
                    n.body
                ));
            }
            fs::write(&p, out).map_err(|e| e.to_string())?;
            p
        }
        ExportFormat::JsonBundle => {
            let p = export_dir.join(format!("DockNotes-Bundle-{ts}.docknotes.json"));
            let json = serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())?;
            fs::write(&p, json).map_err(|e| e.to_string())?;
            p
        }
    };
    Ok(path)
}

/// Writes or updates a plain Markdown file (`note-<id>.md`) in the user's configured sync folder.
pub fn sync_all_to_folder() {
    let Some(folder) = settings::sync_folder() else {
        return;
    };
    if fs::create_dir_all(&folder).is_err() {
        return;
    }
    for n in list_all() {
        write_sync_file(&folder, &n);
    }
}

fn sync_note_to_folder(note: &Note) {
    let Some(folder) = settings::sync_folder() else {
        return;
    };
    if fs::create_dir_all(&folder).is_ok() {
        write_sync_file(&folder, note);
    }
}

fn write_sync_file(folder: &Path, note: &Note) {
    let file_path = folder.join(format!("note-{:04}.md", note.id));
    if note.archived {
        let _ = fs::remove_file(&file_path);
        let arch_dir = folder.join("archived");
        let _ = fs::create_dir_all(&arch_dir);
        let arch_path = arch_dir.join(format!("note-{:04}.md", note.id));
        let content = format!("# {}\n\n{}\n", note.display_title(), note.body);
        let _ = fs::write(arch_path, content);
    } else {
        let content = format!("# {}\n\n{}\n", note.display_title(), note.body);
        let _ = fs::write(file_path, content);
    }
}

fn remove_note_from_sync_folder(id: i64) {
    let Some(folder) = settings::sync_folder() else {
        return;
    };
    let _ = fs::remove_file(folder.join(format!("note-{:04}.md", id)));
    let _ = fs::remove_file(folder.join("archived").join(format!("note-{:04}.md", id)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_color_wraps_and_maps_consistently() {
        assert_eq!(NoteColor::from_u8(0), NoteColor::Gold);
        assert_eq!(NoteColor::from_u8(7), NoteColor::Slate);
        assert_eq!(NoteColor::from_u8(8), NoteColor::Gold);
        assert_eq!(NoteColor::ALL.len(), 8);
    }

    #[test]
    fn encrypt_decrypt_round_trip() {
        let key = [42u8; 32];
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let plain = "Meeting notes — Tuesday 10:00 AM\n- Review PR #14";
        let blob1 = encrypt_text(&cipher, plain);
        let blob2 = encrypt_text(&cipher, plain);
        assert_ne!(blob1, blob2, "random nonce should produce distinct ciphertexts");
        assert_eq!(decrypt_text(&cipher, &blob1), plain);
        assert_eq!(decrypt_text(&cipher, &blob2), plain);
    }

    #[test]
    fn strip_markdown_handles_headings_checkboxes_and_bold() {
        assert_eq!(strip_markdown_inline("# Title"), "Title");
        assert_eq!(strip_markdown_inline("## Sub"), "Sub");
        assert_eq!(strip_markdown_inline("- [ ] Buy milk"), "☐ Buy milk");
        assert_eq!(strip_markdown_inline("- [x] Done"), "☑ Done");
        assert_eq!(strip_markdown_inline("**Important**"), "Important");
    }

    #[test]
    fn display_title_falls_back_to_first_body_line() {
        let note = Note {
            id: 1,
            title: "   ".into(),
            body: "\n- [ ] Check staging deploy\nSecond line".into(),
            color: NoteColor::Sky,
            position: 0,
            pinned: false,
            archived: false,
            created_at: 0,
            updated_at: 0,
        };
        assert_eq!(note.display_title(), "☐ Check staging deploy");
        assert_eq!(note.preview_snippet(), "☐ Check staging deploy — Second line");
    }
}
