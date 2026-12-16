use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;

/// 便签窗口尺寸记忆版本。旧版本只记忆用户拖动后的物理尺寸，
/// 升级到 2 后所有历史便签在下次打开时统一重置为与轻量词典一致的默认尺寸。
pub const NOTE_BOUNDS_VERSION: u8 = 2;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct NoteBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize)]
pub struct NoteRecord {
    pub id: i64,
    pub document: Value,
    pub pinned: bool,
    pub opacity: u8,
    pub bounds: Option<NoteBounds>,
    #[serde(skip)]
    pub bounds_version: u8,
}

impl NoteRecord {
    /// 历史便签的窗口尺寸只在首次打开时重置一次，之后仍尊重用户的拖动与缩放。
    pub fn needs_default_size(&self) -> bool {
        self.bounds_version < NOTE_BOUNDS_VERSION
    }
}

#[derive(Serialize)]
pub struct NoteImage {
    id: i64,
    mime: &'static str,
}

fn storage_error(error: rusqlite::Error) -> String {
    format!("便签数据库操作失败：{error}")
}

pub fn open(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open(path).map_err(storage_error)?;
    prepare(&connection)?;
    Ok(connection)
}

fn prepare(connection: &Connection) -> Result<(), String> {
    connection.busy_timeout(Duration::from_secs(3)).map_err(storage_error)?;
    connection.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS notes (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           document TEXT NOT NULL,
           preview TEXT NOT NULL DEFAULT '',
           search_text TEXT NOT NULL DEFAULT '',
           updated_at INTEGER NOT NULL,
           deleted_at INTEGER,
           pinned INTEGER NOT NULL DEFAULT 0,
           opacity INTEGER NOT NULL DEFAULT 96,
           bounds TEXT,
           bounds_version INTEGER NOT NULL DEFAULT 1
         );
         CREATE TABLE IF NOT EXISTS note_images (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
           bytes BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS note_images_owner ON note_images (note_id);",
    ).map_err(storage_error)?;
    // 旧数据库没有尺寸版本列，补列后历史便签的 bounds_version 会取默认值 1。
    if !has_column(connection, "notes", "bounds_version")? {
        connection.execute_batch(
            "ALTER TABLE notes ADD COLUMN bounds_version INTEGER NOT NULL DEFAULT 1",
        ).map_err(storage_error)?;
    }
    Ok(())
}

fn has_column(connection: &Connection, table: &str, column: &str) -> Result<bool, String> {
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(storage_error)?;
    let mut rows = statement.query([]).map_err(storage_error)?;
    while let Some(row) = rows.next().map_err(storage_error)? {
        let name: String = row.get(1).map_err(storage_error)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn insert_empty(connection: &Connection) -> Result<i64, String> {
    let document = json!({ "type": "doc", "content": [{ "type": "paragraph" }] }).to_string();
    connection.execute(
        "INSERT INTO notes(document, updated_at) VALUES (?1, ?2)",
        params![document, Utc::now().timestamp_millis()],
    ).map_err(storage_error)?;
    Ok(connection.last_insert_rowid())
}

pub fn create(connection: &Connection) -> Result<NoteRecord, String> {
    get(connection, insert_empty(connection)?)
}

pub fn get(connection: &Connection, id: i64) -> Result<NoteRecord, String> {
    let (document, pinned, opacity, bounds, bounds_version): (String, bool, u8, Option<String>, u8) = connection
        .query_row(
            "SELECT document, pinned, opacity, bounds, bounds_version
             FROM notes WHERE id = ?1 AND deleted_at IS NULL",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(storage_error)?
        .ok_or("找不到这张便签")?;
    Ok(NoteRecord {
        id,
        document: serde_json::from_str(&document).map_err(|error| format!("读取便签正文失败：{error}"))?,
        pinned,
        opacity,
        bounds: bounds.and_then(|value| serde_json::from_str(&value).ok()),
        bounds_version,
    })
}

fn document_summary(document: &Value) -> (String, String) {
    fn collect(node: &Value, text: &mut String, links: &mut String, has_image: &mut bool) {
        if let Some(value) = node["text"].as_str() {
            text.push_str(value);
        }
        if let Some(marks) = node["marks"].as_array() {
            for mark in marks {
                if mark["type"] == "link" {
                    if let Some(href) = mark["attrs"]["href"].as_str() {
                        links.push(' ');
                        links.push_str(href);
                    }
                }
            }
        }
        if let Some(children) = node["content"].as_array() {
            for child in children {
                collect(child, text, links, has_image);
            }
        }
        match node["type"].as_str() {
            Some("paragraph" | "heading" | "hardBreak" | "codeBlock") => text.push('\n'),
            Some("noteImage") => *has_image = true,
            _ => {}
        }
    }

    let mut text = String::new();
    let mut links = String::new();
    let mut has_image = false;
    collect(document, &mut text, &mut links, &mut has_image);
    let preview = text.lines().map(str::trim).find(|line| !line.is_empty())
        .map(|line| line.chars().take(120).collect())
        .unwrap_or_else(|| if has_image { "图片便签".into() } else { String::new() });
    text.push_str(&links);
    if has_image {
        text.push_str(" 图片");
    }
    (preview, text)
}

pub fn save(
    connection: &Connection,
    id: i64,
    document: &Value,
    pinned: bool,
    opacity: u8,
    bounds: Option<NoteBounds>,
) -> Result<(), String> {
    if document["type"] != "doc" {
        return Err("便签正文格式无效".into());
    }
    let encoded = document.to_string();
    if encoded.len() > MAX_DOCUMENT_BYTES {
        return Err("便签正文过长，请分到另一张便签".into());
    }
    let (preview, search_text) = document_summary(document);
    let bounds = bounds.map(|value| serde_json::to_string(&value)).transpose()
        .map_err(|error| format!("保存便签位置失败：{error}"))?;

    // 移动窗口和调整透明度时保留正文的最后编辑时间。
    let changed = connection.execute(
        "UPDATE notes SET
           updated_at = CASE WHEN document <> ?2 THEN ?7 ELSE updated_at END,
           document = ?2, preview = ?3, search_text = ?4,
           pinned = ?5, opacity = ?6, bounds = coalesce(?8, bounds),
           bounds_version = ?9
         WHERE id = ?1 AND deleted_at IS NULL",
        params![id, encoded, preview, search_text, pinned, opacity.clamp(0, 100),
                Utc::now().timestamp_millis(), bounds, NOTE_BOUNDS_VERSION],
    ).map_err(storage_error)?;
    if changed == 0 {
        return Err("找不到这张便签".into());
    }
    Ok(())
}

/// 只保存窗口相关偏好（置顶 / 透明度 / 位置尺寸），不触碰正文与编辑时间。
pub fn save_prefs(
    connection: &Connection,
    id: i64,
    pinned: bool,
    opacity: u8,
    bounds: Option<NoteBounds>,
) -> Result<(), String> {
    let bounds = bounds.map(|value| serde_json::to_string(&value)).transpose()
        .map_err(|error| format!("保存便签位置失败：{error}"))?;
    let changed = connection.execute(
        "UPDATE notes SET
           pinned = ?2, opacity = ?3, bounds = coalesce(?4, bounds), bounds_version = ?5
         WHERE id = ?1 AND deleted_at IS NULL",
        params![id, pinned, opacity.clamp(0, 100), bounds, NOTE_BOUNDS_VERSION],
    ).map_err(storage_error)?;
    if changed == 0 {
        return Err("找不到这张便签".into());
    }
    Ok(())
}

pub fn discard_empty(connection: &Connection, id: i64) -> Result<(), String> {
    connection.execute("DELETE FROM notes WHERE id = ?1 AND preview = ''", [id])
        .map_err(storage_error)?;
    Ok(())
}

pub fn add_image(connection: &Connection, note_id: i64, bytes: &[u8]) -> Result<NoteImage, String> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("图片超过 32 MiB，请缩小后再插入".into());
    }
    let mime = match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => "image/png",
        Ok(image::ImageFormat::Jpeg) => "image/jpeg",
        Ok(image::ImageFormat::WebP) => "image/webp",
        Ok(image::ImageFormat::Gif) => "image/gif",
        Ok(image::ImageFormat::Bmp) => "image/bmp",
        _ => return Err("请选择 PNG、JPEG、WebP、GIF 或 BMP 图片".into()),
    };
    let inserted = connection.execute(
        "INSERT INTO note_images(note_id, bytes)
         SELECT id, ?2 FROM notes WHERE id = ?1 AND deleted_at IS NULL",
        params![note_id, bytes],
    ).map_err(storage_error)?;
    if inserted == 0 {
        return Err("找不到这张便签".into());
    }
    Ok(NoteImage { id: connection.last_insert_rowid(), mime })
}

pub fn read_image(connection: &Connection, note_id: i64, image_id: i64) -> Result<Vec<u8>, String> {
    connection.query_row(
        "SELECT bytes FROM note_images WHERE id = ?1 AND note_id = ?2",
        params![image_id, note_id],
        |row| row.get(0),
    ).optional().map_err(storage_error)?.ok_or_else(|| "找不到这张便签图片".into())
}

pub fn create_with_image(connection: &mut Connection, bytes: &[u8]) -> Result<NoteRecord, String> {
    let transaction = connection.transaction().map_err(storage_error)?;
    let id = insert_empty(&transaction)?;
    let image = add_image(&transaction, id, bytes)?;
    let document = json!({
        "type": "doc",
        "content": [
            { "type": "noteImage", "attrs": { "imageId": image.id, "mime": image.mime } },
            { "type": "paragraph" }
        ]
    });
    save(&transaction, id, &document, false, 96, None)?;
    transaction.commit().map_err(storage_error)?;
    get(connection, id)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn note_reopens_with_rich_text_settings_links_and_attachments() {
        let path = std::env::temp_dir().join(format!(
            "litekit-note-test-{}-{}.sqlite3",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        ));
        let mut connection = open(&path).unwrap();
        let mut png = Vec::new();
        image::DynamicImage::new_rgba8(2, 1)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let note = create_with_image(&mut connection, &png).unwrap();
        let id = note.id;
        assert_eq!(note.bounds_version, NOTE_BOUNDS_VERSION);
        let image_id = note.document["content"][0]["attrs"]["imageId"].as_i64().unwrap();
        assert_eq!(preview_of(&connection, id), "图片便签");
        let mut document = note.document;
        document["content"][1]["content"] = json!([{
            "type": "text",
            "text": "项目资料",
            "marks": [
                { "type": "bold" },
                { "type": "link", "attrs": { "href": "https://example.com/Guide" } }
            ]
        }]);
        let bounds = NoteBounds { x: -450, y: 30, width: 440, height: 330 };
        save(&connection, id, &document, true, 72, Some(bounds)).unwrap();
        drop(connection);

        let connection = open(&path).unwrap();
        let reopened = get(&connection, id).unwrap();
        assert_eq!(reopened.document, document);
        assert!(reopened.pinned);
        assert_eq!(reopened.opacity, 72);
        assert_eq!(reopened.bounds.unwrap().x, -450);
        assert_eq!(reopened.bounds_version, NOTE_BOUNDS_VERSION);
        assert!(!reopened.needs_default_size());
        assert_eq!(read_image(&connection, id, image_id).unwrap(), png);
        assert_eq!(preview_of(&connection, id), "项目资料");

        // 不透明度跟随字幕浮窗改为 0–100% 全区间，超出范围时夹取。
        save(&connection, id, &document, true, 0, Some(bounds)).unwrap();
        assert_eq!(get(&connection, id).unwrap().opacity, 0);
        save(&connection, id, &document, true, 100, Some(bounds)).unwrap();
        assert_eq!(get(&connection, id).unwrap().opacity, 100);
        save(&connection, id, &document, true, 255, Some(bounds)).unwrap();
        assert_eq!(get(&connection, id).unwrap().opacity, 100);

        // 拖动/缩放只写偏好：不改正文，也不刷新编辑时间。
        connection.execute("UPDATE notes SET updated_at = 123 WHERE id = ?1", [id]).unwrap();
        save_prefs(&connection, id, false, 33, Some(bounds)).unwrap();
        let preference_saved = get(&connection, id).unwrap();
        assert!(!preference_saved.pinned);
        assert_eq!(preference_saved.opacity, 33);
        assert_eq!(preference_saved.document, document);
        let updated_at: i64 = connection
            .query_row("SELECT updated_at FROM notes WHERE id = ?1", [id], |row| row.get(0))
            .unwrap();
        assert_eq!(updated_at, 123);

        let blank = create(&connection).unwrap();
        assert!(read_image(&connection, blank.id, image_id).is_err());
        discard_empty(&connection, blank.id).unwrap();
        assert!(get(&connection, blank.id).is_err());
        assert_eq!(read_image(&connection, id, image_id).unwrap(), png);
        drop(connection);
        let _ = fs::remove_file(path);
    }

    fn preview_of(connection: &Connection, id: i64) -> String {
        connection
            .query_row("SELECT preview FROM notes WHERE id = ?1", [id], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn legacy_database_adds_bounds_version_and_resets_size_once() {
        let path = std::env::temp_dir().join(format!(
            "litekit-note-legacy-test-{}-{}.sqlite3",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        ));
        let legacy = Connection::open(&path).unwrap();
        legacy.execute_batch(
            "CREATE TABLE notes (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               document TEXT NOT NULL,
               preview TEXT NOT NULL DEFAULT '',
               search_text TEXT NOT NULL DEFAULT '',
               updated_at INTEGER NOT NULL,
               deleted_at INTEGER,
               pinned INTEGER NOT NULL DEFAULT 0,
               opacity INTEGER NOT NULL DEFAULT 96,
               bounds TEXT
             );",
        ).unwrap();
        legacy.execute(
            "INSERT INTO notes(document, updated_at, bounds) VALUES (?1, ?2, ?3)",
            params![
                json!({ "type": "doc", "content": [{ "type": "paragraph" }] }).to_string(),
                Utc::now().timestamp_millis(),
                serde_json::to_string(&NoteBounds { x: 120, y: 80, width: 380, height: 310 }).unwrap(),
            ],
        ).unwrap();
        drop(legacy);

        let connection = open(&path).unwrap();
        assert!(has_column(&connection, "notes", "bounds_version").unwrap());
        let note = get(&connection, 1).unwrap();
        assert_eq!(note.bounds_version, 1);
        assert!(note.needs_default_size());
        save(&connection, 1, &note.document, note.pinned, note.opacity, note.bounds).unwrap();
        let migrated = get(&connection, 1).unwrap();
        assert_eq!(migrated.bounds_version, NOTE_BOUNDS_VERSION);
        assert!(!migrated.needs_default_size());
        assert_eq!(migrated.bounds.unwrap().width, 380);
        drop(connection);
        let _ = fs::remove_file(path);
    }

}
