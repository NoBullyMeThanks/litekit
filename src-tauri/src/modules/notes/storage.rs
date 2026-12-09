use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;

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
}

#[derive(Serialize)]
pub struct NoteSummary {
    id: i64,
    preview: String,
    updated_at: i64,
    pinned: bool,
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
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS notes (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           document TEXT NOT NULL,
           preview TEXT NOT NULL DEFAULT '',
           search_text TEXT NOT NULL DEFAULT '',
           updated_at INTEGER NOT NULL,
           deleted_at INTEGER,
           pinned INTEGER NOT NULL DEFAULT 0,
           opacity INTEGER NOT NULL DEFAULT 96,
           bounds TEXT
         );
         CREATE TABLE IF NOT EXISTS note_images (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
           bytes BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS note_images_owner ON note_images (note_id);",
    ).map_err(storage_error)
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
    let (document, pinned, opacity, bounds): (String, bool, u8, Option<String>) = connection
        .query_row(
            "SELECT document, pinned, opacity, bounds FROM notes WHERE id = ?1 AND deleted_at IS NULL",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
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
    })
}

pub fn list(connection: &Connection, query: &str, deleted: bool) -> Result<Vec<NoteSummary>, String> {
    let mut statement = connection.prepare(
        "SELECT id, preview, updated_at, pinned FROM notes
         WHERE preview <> '' AND (deleted_at IS NOT NULL) = ?1
           AND instr(lower(search_text), lower(?2)) > 0
         ORDER BY updated_at DESC, id DESC",
    ).map_err(storage_error)?;
    let rows = statement.query_map(params![deleted, query.trim()], |row| {
        Ok(NoteSummary {
            id: row.get(0)?,
            preview: row.get(1)?,
            updated_at: row.get(2)?,
            pinned: row.get(3)?,
        })
    }).map_err(storage_error)?;
    rows.collect::<Result<_, _>>().map_err(storage_error)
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
           pinned = ?5, opacity = ?6, bounds = coalesce(?8, bounds)
         WHERE id = ?1 AND deleted_at IS NULL",
        params![id, encoded, preview, search_text, pinned, opacity.clamp(40, 100),
                Utc::now().timestamp_millis(), bounds],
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

pub fn set_deleted(connection: &Connection, id: i64, deleted: bool) -> Result<(), String> {
    connection.execute(
        "UPDATE notes SET deleted_at = ?2 WHERE id = ?1 AND preview <> ''",
        params![id, deleted.then(|| Utc::now().timestamp_millis())],
    ).map_err(storage_error)?;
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
        let image_id = note.document["content"][0]["attrs"]["imageId"].as_i64().unwrap();
        assert_eq!(list(&connection, "", false).unwrap()[0].preview, "图片便签");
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
        assert_eq!(read_image(&connection, id, image_id).unwrap(), png);
        assert_eq!(list(&connection, "guide", false).unwrap()[0].preview, "项目资料");

        let blank = create(&connection).unwrap();
        assert!(read_image(&connection, blank.id, image_id).is_err());
        discard_empty(&connection, blank.id).unwrap();
        assert!(get(&connection, blank.id).is_err());
        set_deleted(&connection, id, true).unwrap();
        assert!(list(&connection, "", false).unwrap().is_empty());
        assert_eq!(list(&connection, "", true).unwrap()[0].id, id);
        set_deleted(&connection, id, false).unwrap();
        assert_eq!(read_image(&connection, id, image_id).unwrap(), png);
        assert_eq!(list(&connection, "项目", false).unwrap()[0].id, id);
        drop(connection);
        let _ = fs::remove_file(path);
    }

}
