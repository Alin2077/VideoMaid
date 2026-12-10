use std::collections::HashSet;

use rusqlite::{params, Connection};

use crate::model::{CategoryRow, TagRow};

// ── 分类 ────────────────────────────────────────────────────────────────
// 分类是项目级的：每个项目各有一套，互不可见（和 tags 一样按 project_id 圈）。

/// 建分类：名字 trim，重复则直接返回既有那条（幂等）。
pub fn create_category(
    conn: &Connection,
    project_id: i64,
    name: &str,
) -> rusqlite::Result<CategoryRow> {
    let name = name.trim();
    if name.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName("分类名不能为空".into()));
    }
    conn.execute(
        "INSERT OR IGNORE INTO categories (project_id, name) VALUES (?1, ?2)",
        params![project_id, name],
    )?;
    category_row(conn, project_id, name)
}

fn category_row(conn: &Connection, project_id: i64, name: &str) -> rusqlite::Result<CategoryRow> {
    let (id, tag_count) = conn.query_row(
        "SELECT c.id, (SELECT COUNT(*) FROM tags t WHERE t.category_id = c.id)
         FROM categories c WHERE c.project_id = ?1 AND c.name = ?2",
        params![project_id, name],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
    Ok(CategoryRow { id, name: name.to_string(), tag_count })
}

/// 列分类，带上各自名下有多少标签。按创建顺序（id）排，不按名字，
/// 否则中文名一排序就变成用户看不懂的字母序。
pub fn list_categories(conn: &Connection, project_id: i64) -> rusqlite::Result<Vec<CategoryRow>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.name, COUNT(t.id) AS tag_cnt
         FROM categories c
         LEFT JOIN tags t ON t.category_id = c.id
         WHERE c.project_id = ?1
         GROUP BY c.id
         ORDER BY c.id",
    )?;
    let rows = stmt.query_map(params![project_id], |r| {
        Ok(CategoryRow { id: r.get(0)?, name: r.get(1)?, tag_count: r.get(2)? })
    })?;
    rows.collect()
}

pub fn rename_category(
    conn: &Connection,
    project_id: i64,
    category_id: i64,
    name: &str,
) -> rusqlite::Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName("分类名不能为空".into()));
    }
    if category_name_taken(conn, project_id, name, Some(category_id))? {
        return Err(rusqlite::Error::InvalidParameterName("已有同名分类".into()));
    }
    let n = conn.execute(
        "UPDATE categories SET name = ?1 WHERE id = ?2 AND project_id = ?3",
        params![name, category_id, project_id],
    )?;
    if n == 0 {
        return Err(rusqlite::Error::InvalidParameterName("分类不存在".into()));
    }
    Ok(())
}

fn category_name_taken(
    conn: &Connection,
    project_id: i64,
    name: &str,
    except_id: Option<i64>,
) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM categories
         WHERE project_id = ?1 AND name = ?2 AND (?3 IS NULL OR id <> ?3)",
        params![project_id, name, except_id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// 删分类：只删分类本身，名下的标签退回「未分类」（靠外键 ON DELETE SET NULL）。
/// 删掉分类绝不应该连带丢掉用户打过的那些标签。
pub fn delete_category(conn: &Connection, project_id: i64, category_id: i64) -> rusqlite::Result<()> {
    let n = conn.execute(
        "DELETE FROM categories WHERE id = ?1 AND project_id = ?2",
        params![category_id, project_id],
    )?;
    if n == 0 {
        return Err(rusqlite::Error::InvalidParameterName("分类不存在".into()));
    }
    Ok(())
}

// ── 标签 ────────────────────────────────────────────────────────────────

/// 建标签：名字 trim，重名则返回既有那条（幂等）。
/// `category_id` 必须是**当前项目**的分类，否则报错——不给跨项目挂分类的机会。
/// 命中重名时不会改动已有标签的分类（幂等优先；要换分类走 set_tag_category）。
pub fn create_tag(
    conn: &Connection,
    project_id: i64,
    name: &str,
    category_id: Option<i64>,
) -> rusqlite::Result<TagRow> {
    let name = name.trim();
    if name.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName("标签名不能为空".into()));
    }
    if let Some(cid) = category_id {
        project_category_name(conn, project_id, cid)?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO tags (project_id, name, category_id) VALUES (?1, ?2, ?3)",
        params![project_id, name, category_id],
    )?;
    let (id, stored_cat): (i64, Option<i64>) = conn.query_row(
        "SELECT id, category_id FROM tags WHERE project_id = ?1 AND name = ?2",
        params![project_id, name],
        |r| Ok((r.get(0)?, r.get(1)?)))?;
    // 命中重名时 INSERT OR IGNORE 什么都没做，分类还是原来的；回给前端的是**真实**归属。
    let category_name = if stored_cat.is_some() {
        category_name_for_tag(conn, project_id, id)?
    } else {
        None
    };
    Ok(TagRow { id, name: name.to_string(), count: 0, category_id: stored_cat, category_name })
}

fn project_category_name(conn: &Connection, project_id: i64, category_id: i64) -> rusqlite::Result<String> {
    conn.query_row(
        "SELECT name FROM categories WHERE id = ?1 AND project_id = ?2",
        params![category_id, project_id],
        |r| r.get(0),
    )
    .map_err(|_| rusqlite::Error::InvalidParameterName("分类不存在".into()))
}

fn category_name_for_tag(conn: &Connection, project_id: i64, tag_id: i64) -> rusqlite::Result<Option<String>> {
    match conn.query_row(
        "SELECT c.name FROM tags t JOIN categories c ON c.id = t.category_id
         WHERE t.id = ?1 AND t.project_id = ?2",
        params![tag_id, project_id],
        |r| r.get::<_, String>(0),
    ) {
        Ok(name) => Ok(Some(name)),
        // 标签没分类，或分类指向了别的项目（不该发生）——按未分类处理。
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 列标签：带上引用视频数和所属分类。
/// 排序按「分类顺序 → 标签名」，未分类垫底；前端也是按这个顺序分组的。
pub fn list_tags(conn: &Connection, project_id: i64) -> rusqlite::Result<Vec<TagRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, COUNT(vt.video_id) AS cnt, t.category_id, c.name
         FROM tags t
         LEFT JOIN video_tags vt ON vt.tag_id = t.id
         LEFT JOIN categories c ON c.id = t.category_id
         WHERE t.project_id = ?1
         GROUP BY t.id
         ORDER BY (t.category_id IS NULL), t.category_id, t.name",
    )?;
    let rows = stmt.query_map(params![project_id], |r| {
        Ok(TagRow {
            id: r.get(0)?,
            name: r.get(1)?,
            count: r.get(2)?,
            category_id: r.get(3)?,
            category_name: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// 把标签挪到另一个分类（None = 未分类）。标签与分类都必须属于当前项目。
pub fn set_tag_category(
    conn: &Connection,
    project_id: i64,
    tag_id: i64,
    category_id: Option<i64>,
) -> rusqlite::Result<()> {
    if let Some(cid) = category_id {
        project_category_name(conn, project_id, cid)?;
    }
    let n = conn.execute(
        "UPDATE tags SET category_id = ?1 WHERE id = ?2 AND project_id = ?3",
        params![category_id, tag_id, project_id],
    )?;
    if n == 0 {
        return Err(rusqlite::Error::InvalidParameterName("标签不存在".into()));
    }
    Ok(())
}

/// 标签改名。重名要提前拦下来：直接 UPDATE 会撞 UNIQUE 约束，
/// 抛出来的是 SQLite 原始错误，用户看不懂。
pub fn rename_tag(conn: &Connection, project_id: i64, tag_id: i64, new_name: &str) -> rusqlite::Result<()> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName("标签名不能为空".into()));
    }
    let dup: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tags
         WHERE project_id = ?1 AND name = ?2 AND id <> ?3",
        params![project_id, new_name, tag_id],
        |r| r.get(0),
    )?;
    if dup > 0 {
        return Err(rusqlite::Error::InvalidParameterName("已有同名标签".into()));
    }
    let n = conn.execute(
        "UPDATE tags SET name = ?1 WHERE id = ?2 AND project_id = ?3",
        params![new_name, tag_id, project_id],
    )?;
    if n == 0 {
        return Err(rusqlite::Error::InvalidParameterName("标签不存在".into()));
    }
    Ok(())
}

/// 合并标签：把 `from_ids` 的视频关联整体挪到 `into_id`，然后删掉这些源标签。
/// 近义标签（蓝光 / BluRay）唯一收拾手段，禁止随手新建之后必然会用到。
pub fn merge_tags(
    conn: &Connection,
    project_id: i64,
    from_ids: &[i64],
    into_id: i64,
) -> rusqlite::Result<()> {
    let valid = project_tag_ids(conn, project_id)?;
    if !valid.contains(&into_id) {
        return Err(rusqlite::Error::InvalidParameterName("目标标签不存在".into()));
    }
    // 源标签去掉无效的、去掉目标自己（自己合进自己没意义），再去重。
    let mut sources: Vec<i64> = from_ids
        .iter()
        .copied()
        .filter(|t| *t != into_id && valid.contains(t))
        .collect();
    sources.sort_unstable();
    sources.dedup();
    if sources.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName("没有可合并的标签".into()));
    }

    let tx = conn.unchecked_transaction()?;
    for src in &sources {
        // 一条 SQL 搬关联：INSERT OR IGNORE 让两边都打过的视频自然去重。
        tx.execute(
            "INSERT OR IGNORE INTO video_tags (video_id, tag_id)
             SELECT video_id, ?2 FROM video_tags WHERE tag_id = ?1",
            params![src, into_id],
        )?;
        tx.execute("DELETE FROM video_tags WHERE tag_id = ?1", params![src])?;
        tx.execute("DELETE FROM tags WHERE id = ?1 AND project_id = ?2", params![src, project_id])?;
    }
    tx.commit()
}

/// 清理没有任何视频引用的标签，返回删掉的个数。
/// 只在禁止随手新建之后才有意义：留着空标签只会让选择器越来越长。
pub fn delete_unused_tags(conn: &Connection, project_id: i64) -> rusqlite::Result<i64> {
    let n = conn.execute(
        "DELETE FROM tags WHERE project_id = ?1
           AND id NOT IN (SELECT tag_id FROM video_tags)",
        params![project_id],
    )?;
    Ok(n as i64)
}

/// 只删属于当前项目的标签。跨项目的 tag_id 一律视为不存在（返回 Err），
/// 避免误删别的项目的标签及其 video_tags 级联关联。
pub fn delete_tag(conn: &Connection, project_id: i64, tag_id: i64) -> rusqlite::Result<()> {
    let n = conn.execute(
        "DELETE FROM tags WHERE id = ?1 AND project_id = ?2",
        params![tag_id, project_id],
    )?;
    if n == 0 {
        return Err(rusqlite::Error::InvalidParameterName("标签不存在".into()));
    }
    Ok(())
}

/// 只在测试里用：读某个视频的标签 id（按 id 升序）。产品代码走 tag_map 批量取。
#[cfg(test)]
pub fn video_tag_ids(conn: &Connection, video_id: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt =
        conn.prepare("SELECT tag_id FROM video_tags WHERE video_id = ?1 ORDER BY tag_id")?;
    let rows = stmt.query_map(params![video_id], |r| r.get(0))?;
    rows.collect()
}

fn project_video_ids(conn: &Connection, project_id: i64) -> rusqlite::Result<HashSet<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM videos WHERE project_id = ?1")?;
    let rows = stmt.query_map(params![project_id], |r| r.get(0))?;
    rows.collect()
}

fn project_tag_ids(conn: &Connection, project_id: i64) -> rusqlite::Result<HashSet<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM tags WHERE project_id = ?1")?;
    let rows = stmt.query_map(params![project_id], |r| r.get(0))?;
    rows.collect()
}

/// 批量给视频加标签（幂等）。只处理属于当前项目的 video_id / tag_id，
/// 跨项目的 id 直接忽略，既不报错也不写入。
pub fn add_tags_to_videos(
    conn: &Connection,
    project_id: i64,
    video_ids: &[i64],
    tag_ids: &[i64],
) -> rusqlite::Result<()> {
    let valid_videos = project_video_ids(conn, project_id)?;
    let valid_tags = project_tag_ids(conn, project_id)?;
    let tx = conn.unchecked_transaction()?;
    for v in video_ids {
        if !valid_videos.contains(v) {
            continue;
        }
        for t in tag_ids {
            if !valid_tags.contains(t) {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO video_tags (video_id, tag_id) VALUES (?1, ?2)",
                params![v, t],
            )?;
        }
    }
    tx.commit()
}

pub fn remove_tags_from_videos(
    conn: &Connection,
    project_id: i64,
    video_ids: &[i64],
    tag_ids: &[i64],
) -> rusqlite::Result<()> {
    let valid_videos = project_video_ids(conn, project_id)?;
    let valid_tags = project_tag_ids(conn, project_id)?;
    let tx = conn.unchecked_transaction()?;
    for v in video_ids {
        if !valid_videos.contains(v) {
            continue;
        }
        for t in tag_ids {
            if !valid_tags.contains(t) {
                continue;
            }
            tx.execute(
                "DELETE FROM video_tags WHERE video_id = ?1 AND tag_id = ?2",
                params![v, t],
            )?;
        }
    }
    tx.commit()
}

pub fn set_rating(
    conn: &Connection,
    project_id: i64,
    video_id: i64,
    rating: i32,
) -> rusqlite::Result<()> {
    let rating = rating.clamp(0, 5);
    conn.execute(
        "UPDATE videos SET rating = ?1 WHERE id = ?2 AND project_id = ?3",
        params![rating, video_id, project_id],
    )?;
    Ok(())
}

pub fn set_rating_for_videos(
    conn: &Connection,
    project_id: i64,
    video_ids: &[i64],
    rating: i32,
) -> rusqlite::Result<()> {
    let rating = rating.clamp(0, 5);
    let tx = conn.unchecked_transaction()?;
    for v in video_ids {
        tx.execute(
            "UPDATE videos SET rating = ?1 WHERE id = ?2 AND project_id = ?3",
            params![rating, v, project_id],
        )?;
    }
    tx.commit()
}

/// 简介的字符上限。前端 textarea 也按这个长度限制，避免两边口径不一致。
pub const NOTE_MAX_CHARS: usize = 4000;

/// 写「简介」：两端空白去掉，超长按字符数截断（中文一个字算 1，不按字节）。
/// 和 set_rating 一样只认当前项目里的 video_id，跨项目的 id 静默忽略。
/// 返回真正落库的文本，前端直接用它覆盖本地值，不必再查一次。
pub fn set_note(
    conn: &Connection,
    project_id: i64,
    video_id: i64,
    note: &str,
) -> rusqlite::Result<String> {
    let note = note.trim();
    let note: &str = if note.chars().count() > NOTE_MAX_CHARS {
        // nth() 给出第 N 个字符之后的位置，截断点不会切在多字节字符中间。
        match note.char_indices().nth(NOTE_MAX_CHARS) {
            Some((i, _)) => &note[..i],
            None => note,
        }
    } else {
        note
    };
    conn.execute(
        "UPDATE videos SET note = ?1 WHERE id = ?2 AND project_id = ?3",
        params![note, video_id, project_id],
    )?;
    Ok(note.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Connection, i64, i64) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("a.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();
        let vid = conn.query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0)).unwrap();
        (dir, conn, pid, vid)
    }

    #[test]
    fn create_tag_is_unique_per_project() {
        let (_d, conn, pid, _v) = setup();
        let t = create_tag(&conn, pid, "喜剧", None).unwrap();
        assert!(t.id > 0);
        assert_eq!(t.name, "喜剧");
        let dup = create_tag(&conn, pid, "喜剧", None).unwrap();
        assert_eq!(dup.id, t.id, "重复创建应返回同一个 id");
    }

    #[test]
    fn create_tag_returns_trimmed_name() {
        let (_d, conn, pid, _v) = setup();
        let t = create_tag(&conn, pid, "  蓝光  ", None).unwrap();
        assert_eq!(t.name, "蓝光");
        let stored: String = conn
            .query_row("SELECT name FROM tags WHERE id=?1", params![t.id], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, "蓝光");
    }

    #[test]
    fn add_and_remove_tags_update_video_tags() {
        let (_d, conn, pid, vid) = setup();
        let t = create_tag(&conn, pid, "蓝光", None).unwrap();
        add_tags_to_videos(&conn, pid, &[vid], &[t.id]).unwrap();
        assert_eq!(video_tag_ids(&conn, vid).unwrap(), vec![t.id]);
        remove_tags_from_videos(&conn, pid, &[vid], &[t.id]).unwrap();
        assert!(video_tag_ids(&conn, vid).unwrap().is_empty());
    }

    #[test]
    fn batch_add_tags_is_idempotent() {
        let (_d, conn, pid, vid) = setup();
        let t = create_tag(&conn, pid, "4K", None).unwrap();
        add_tags_to_videos(&conn, pid, &[vid], &[t.id]).unwrap();
        add_tags_to_videos(&conn, pid, &[vid], &[t.id]).unwrap();
        assert_eq!(video_tag_ids(&conn, vid).unwrap().len(), 1);
    }

    #[test]
    fn rating_is_clamped_to_zero_through_five() {
        let (_d, conn, pid, vid) = setup();
        set_rating(&conn, pid, vid, 9).unwrap();
        let r: i32 = conn.query_row("SELECT rating FROM videos WHERE id=?1", params![vid], |r| r.get(0)).unwrap();
        assert_eq!(r, 5);
        set_rating(&conn, pid, vid, -1).unwrap();
        let r: i32 = conn.query_row("SELECT rating FROM videos WHERE id=?1", params![vid], |r| r.get(0)).unwrap();
        assert_eq!(r, 0);
    }

    fn stored_note(conn: &Connection, vid: i64) -> String {
        conn.query_row("SELECT note FROM videos WHERE id=?1", params![vid], |r| r.get(0)).unwrap()
    }

    #[test]
    fn set_note_trims_and_returns_stored_text() {
        let (_d, conn, pid, vid) = setup();
        let saved = set_note(&conn, pid, vid, "\n  一部关于剪辑的教程  \t").unwrap();
        assert_eq!(saved, "一部关于剪辑的教程");
        assert_eq!(stored_note(&conn, vid), "一部关于剪辑的教程");
    }

    #[test]
    fn set_note_accepts_blank_text_to_clear() {
        let (_d, conn, pid, vid) = setup();
        set_note(&conn, pid, vid, "先写一点").unwrap();
        let saved = set_note(&conn, pid, vid, "   ").unwrap();
        assert_eq!(saved, "");
        assert_eq!(stored_note(&conn, vid), "");
    }

    #[test]
    fn set_note_keeps_inner_newlines() {
        let (_d, conn, pid, vid) = setup();
        set_note(&conn, pid, vid, "第一段\n\n第二段").unwrap();
        assert_eq!(stored_note(&conn, vid), "第一段\n\n第二段");
    }

    /// 中文一个字算一个字符：截断按字符不按字节，切出来也必须是合法 UTF-8。
    #[test]
    fn set_note_truncates_by_chars_not_bytes() {
        let (_d, conn, pid, vid) = setup();
        let long = "简".repeat(NOTE_MAX_CHARS + 50);
        let saved = set_note(&conn, pid, vid, &long).unwrap();
        assert_eq!(saved.chars().count(), NOTE_MAX_CHARS);
        assert_eq!(stored_note(&conn, vid), saved);
    }

    /// 项目隔离：换成别的项目的 project_id 去写，不应改动这条视频。
    #[test]
    fn set_note_ignores_videos_from_other_projects() {
        let (_d, conn, pid, vid) = setup();
        set_note(&conn, pid, vid, "本项目的内容").unwrap();
        set_note(&conn, pid + 999, vid, "越权写入").unwrap();
        assert_eq!(stored_note(&conn, vid), "本项目的内容");
    }

    /// 造一个真实的第二个项目（只插 projects 行，满足外键即可），用来测跨项目隔离。
    fn other_project(conn: &Connection) -> i64 {
        conn.execute(
            "INSERT INTO projects (id, root_path, name, created_at, last_opened_at) VALUES (9001, 'other', 'other', 1, 1)",
            [],
        )
        .unwrap();
        9001
    }

    #[test]
    fn category_is_unique_per_project_and_lists_tag_count() {
        let (_d, conn, pid, _v) = setup();
        let c1 = create_category(&conn, pid, "画质").unwrap();
        let c2 = create_category(&conn, pid, "画质").unwrap();
        assert_eq!(c1.id, c2.id, "重名分类应复用");
        let other = other_project(&conn);
        let c3 = create_category(&conn, other, "画质").unwrap();
        assert_ne!(c3.id, c1.id, "不同项目各自一套分类");

        create_tag(&conn, pid, "4K", Some(c1.id)).unwrap();
        create_tag(&conn, pid, "1080P", Some(c1.id)).unwrap();
        let cats = list_categories(&conn, pid).unwrap();
        assert_eq!(cats.len(), 1, "不该看见别的项目的分类");
        assert_eq!(cats[0].tag_count, 2);
    }

    /// 删分类只该把标签退回未分类，标签本身和视频关联都必须留下。
    #[test]
    fn delete_category_leaves_tags_uncategorized_not_deleted() {
        let (_d, conn, pid, vid) = setup();
        let cat = create_category(&conn, pid, "类型").unwrap();
        let tag = create_tag(&conn, pid, "纪录片", Some(cat.id)).unwrap();
        add_tags_to_videos(&conn, pid, &[vid], &[tag.id]).unwrap();

        delete_category(&conn, pid, cat.id).unwrap();
        let tags = list_tags(&conn, pid).unwrap();
        assert_eq!(tags.len(), 1, "标签不该跟着分类一起消失");
        assert_eq!(tags[0].category_id, None);
        assert_eq!(tags[0].category_name, None);
        assert_eq!(video_tag_ids(&conn, vid).unwrap(), vec![tag.id], "打过的标签要保留");
    }

    #[test]
    fn rename_category_is_project_scoped_and_rejects_duplicate_names() {
        let (_d, conn, pid, _v) = setup();
        let a = create_category(&conn, pid, "画质").unwrap();
        let b = create_category(&conn, pid, "类型").unwrap();
        rename_category(&conn, pid, a.id, " 分辨率 ").unwrap();
        let cats = list_categories(&conn, pid).unwrap();
        assert_eq!(cats.iter().find(|c| c.id == a.id).unwrap().name, "分辨率");
        assert!(rename_category(&conn, pid, a.id, "类型").is_err(), "撞名要拦住");
        assert!(rename_category(&conn, other_project(&conn), a.id, "随便").is_err(),
                "不能改到别的项目的分类");
        assert_eq!(b.name, "类型");
    }

    #[test]
    fn create_tag_rejects_category_from_another_project() {
        let (_d, conn, pid, _v) = setup();
        let foreign = create_category(&conn, other_project(&conn), "画质").unwrap();
        let err = create_tag(&conn, pid, "4K", Some(foreign.id)).unwrap_err();
        assert!(format!("{err}").contains("分类不存在"));
        assert!(list_tags(&conn, pid).unwrap().is_empty(), "越权的建标签不该落库");
    }

    #[test]
    fn create_tag_reports_real_category_on_name_hit() {
        let (_d, conn, pid, _v) = setup();
        let a = create_category(&conn, pid, "画质").unwrap();
        let b = create_category(&conn, pid, "音轨").unwrap();
        create_tag(&conn, pid, "蓝光", Some(a.id)).unwrap();
        // 同名再建一次、分类写 b：库里那条不动，返回的也是它真实的分类。
        let again = create_tag(&conn, pid, "蓝光", Some(b.id)).unwrap();
        assert_eq!(again.category_id, Some(a.id));
        assert_eq!(again.category_name.as_deref(), Some("画质"));
    }

    #[test]
    fn set_tag_category_moves_tag_and_validates_project() {
        let (_d, conn, pid, _v) = setup();
        let cat = create_category(&conn, pid, "画质").unwrap();
        let tag = create_tag(&conn, pid, "2160P", None).unwrap();
        set_tag_category(&conn, pid, tag.id, Some(cat.id)).unwrap();
        let tags = list_tags(&conn, pid).unwrap();
        assert_eq!(tags[0].category_name.as_deref(), Some("画质"));
        set_tag_category(&conn, pid, tag.id, None).unwrap();
        assert_eq!(list_tags(&conn, pid).unwrap()[0].category_id, None);
        assert!(set_tag_category(&conn, other_project(&conn), tag.id, None).is_err());
    }

    #[test]
    fn rename_tag_rejects_duplicate_and_missing() {
        let (_d, conn, pid, _v) = setup();
        let a = create_tag(&conn, pid, "蓝光", None).unwrap();
        let _b = create_tag(&conn, pid, "HD", None).unwrap();
        rename_tag(&conn, pid, a.id, " 蓝光 ").unwrap();
        assert!(rename_tag(&conn, pid, a.id, "HD").is_err(), "撞名要拦住");
        assert!(rename_tag(&conn, pid, a.id, "   ").is_err(), "空名要拦住");
        assert!(rename_tag(&conn, pid, 999_999, "X").is_err(), "不存在的标签要拦住");
    }

    /// 合并是「禁止随手新建」之后的治理手段：关联要去重搬运，源标签要消失。
    #[test]
    fn merge_tags_moves_associations_and_dedupes() {
        let (_d, conn, pid, vid) = setup();
        let keep = create_tag(&conn, pid, "蓝光", None).unwrap();
        let dup = create_tag(&conn, pid, "BluRay", None).unwrap();
        let other = create_tag(&conn, pid, "爽片", None).unwrap();
        // vid 同时挂着 keep 和 dup：合并后只能留 keep 一条，不能撞主键。
        add_tags_to_videos(&conn, pid, &[vid], &[keep.id, dup.id, other.id]).unwrap();

        merge_tags(&conn, pid, &[dup.id], keep.id).unwrap();
        let mut left = video_tag_ids(&conn, vid).unwrap();
        left.sort_unstable();
        let mut want = vec![keep.id, other.id];
        want.sort_unstable();
        assert_eq!(left, want, "重复关联被去重，其他标签不受影响");
        let tags = list_tags(&conn, pid).unwrap();
        assert!(tags.iter().all(|t| t.name != "BluRay"), "源标签应已删除");
        assert_eq!(tags.iter().find(|t| t.id == keep.id).unwrap().count, 1);
    }

    #[test]
    fn merge_tags_rejects_foreign_and_self() {
        let (_d, conn, pid, _v) = setup();
        let a = create_tag(&conn, pid, "A", None).unwrap();
        let b = create_tag(&conn, pid, "B", None).unwrap();
        assert!(merge_tags(&conn, pid, &[a.id], a.id).is_err(), "自己合进自己没意义");
        assert!(merge_tags(&conn, pid, &[b.id], 999_999).is_err(), "目标不存在要拦住");
        let foreign = other_project(&conn);
        let ft = create_tag(&conn, foreign, "F", None).unwrap();
        assert!(merge_tags(&conn, pid, &[ft.id], a.id).is_err(), "别的项目的源标签不该能合");
        assert!(list_tags(&conn, foreign).unwrap().iter().any(|t| t.id == ft.id));
    }

    #[test]
    fn delete_unused_tags_only_removes_zero_count() {
        let (_d, conn, pid, vid) = setup();
        let used = create_tag(&conn, pid, "在用", None).unwrap();
        let _free = create_tag(&conn, pid, "没人用", None).unwrap();
        add_tags_to_videos(&conn, pid, &[vid], &[used.id]).unwrap();
        let n = delete_unused_tags(&conn, pid).unwrap();
        assert_eq!(n, 1);
        let tags = list_tags(&conn, pid).unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].name, "在用");
    }
}
