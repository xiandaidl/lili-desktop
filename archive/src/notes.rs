//! Personal notes never share the archive sync tables.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use std::path::Path;

pub struct Notebook(Connection);

#[derive(Default, Debug, Clone, PartialEq)]
pub struct Note {
    pub id: i64,
    revision: i64,
    pub body: String,
    pub pinned: bool,
    pub include: bool,
    pub draft: bool,
    pub trashed: bool,
}

pub struct Summary {
    pub id: i64,
    pub timestamp: i64,
    pub draft: bool,
    pub label: String,
}

impl Notebook {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA secure_delete=ON;
          CREATE TABLE IF NOT EXISTS notes(
           id INTEGER PRIMARY KEY AUTOINCREMENT, revision INTEGER NOT NULL,
           text TEXT NOT NULL, pinned INTEGER NOT NULL, include INTEGER NOT NULL,
           draft INTEGER NOT NULL, updated INTEGER NOT NULL, deleted INTEGER
          );
          CREATE INDEX IF NOT EXISTS note_order ON notes(deleted,pinned,updated);",
        )?;
        let notebook = Self(db);
        notebook.expire()?;
        Ok(notebook)
    }
    fn expire(&self) -> Result<usize> {
        Ok(self.0.execute(
            "DELETE FROM notes WHERE deleted <= unixepoch() - 2592000",
            [],
        )?)
    }

    pub fn load(&self, id: i64) -> Result<Note> {
        Ok(self.0.query_row(
            "SELECT revision,text,pinned,include,draft,deleted IS NOT NULL FROM notes WHERE id=?",
            [id],
            |r| {
                Ok(Note {
                    id,
                    revision: r.get(0)?,
                    body: r.get(1)?,
                    pinned: r.get(2)?,
                    include: r.get(3)?,
                    draft: r.get(4)?,
                    trashed: r.get(5)?,
                })
            },
        )?)
    }
    pub fn list(&self, query: &str, trash: bool) -> Result<Vec<Summary>> {
        let mut stmt = self.0.prepare(
            "SELECT id, substr(text,1,60), pinned, draft,
          coalesce(deleted,updated)
          FROM notes WHERE (deleted IS NOT NULL)=? AND instr(lower(text),lower(?))>0
          ORDER BY deleted DESC,pinned DESC,updated DESC,id DESC",
        )?;
        let rows = stmt
            .query_map(params![trash, query], |r| {
                let body: String = r.get(1)?;
                let pin = if r.get::<_, bool>(2)? { "置顶  " } else { "" };
                let draft = if r.get::<_, bool>(3)? { "草稿  " } else { "" };
                let title = body.split_whitespace().collect::<Vec<_>>().join(" ");
                Ok(Summary {
                    id: r.get(0)?,
                    timestamp: r.get(4)?,
                    draft: r.get(3)?,
                    label: format!(
                        "{pin}{draft}{}",
                        if title.is_empty() {
                            "（空白）"
                        } else {
                            &title
                        }
                    ),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn save(&self, n: &mut Note, draft: bool) -> Result<()> {
        ensure!(!n.trashed, "请先从回收站恢复随笔");
        ensure!(draft || !n.body.trim().is_empty(), "请先写下内容");
        if n.id == 0 {
            if n.body.trim().is_empty() {
                return Ok(());
            }
            self.0.execute(
                "INSERT INTO notes(revision,text,pinned,include,draft,updated)
              VALUES(1,?,?,?,?,unixepoch())",
                params![n.body, n.pinned, n.include, draft],
            )?;
            n.id = self.0.last_insert_rowid();
        } else {
            let affected=self.0.execute("UPDATE notes SET revision=revision+1,text=?,pinned=?,include=?,draft=?,updated=unixepoch()
             WHERE id=? AND revision=? AND deleted IS NULL",params![n.body,n.pinned,n.include,draft,n.id,n.revision])?;
            ensure!(
                affected == 1,
                "其他窗口已改动这篇随笔，请先复制当前文字再重新打开"
            );
        }
        n.revision += 1;
        n.draft = draft;
        Ok(())
    }
    pub fn set_trash(&self, n: &Note, trash: bool) -> Result<()> {
        ensure!(self.0.execute("UPDATE notes SET revision=revision+1,deleted=CASE WHEN ? THEN unixepoch() ELSE NULL END
          WHERE id=? AND revision=? AND (deleted IS NULL)=?",params![trash,n.id,n.revision,trash])?==1,"记录已变动，无法操作");
        Ok(())
    }
    /// Explicitly selected, saved notes only. Never export on automatic draft writes.
    pub fn for_summary(&self) -> Result<Vec<String>> {
        let mut q=self.0.prepare("SELECT text FROM notes WHERE include=1 AND draft=0 AND deleted IS NULL ORDER BY updated,id")?;
        let items = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clean_only_old_trash() {
        let book = Notebook::open(":memory:").unwrap();
        for days in [1, 29, 30, 31] {
            let mut n = Note {
                body: format!("示例{days}"),
                ..Note::default()
            };
            book.save(&mut n, false).unwrap();
            book.0
                .execute(
                    "UPDATE notes SET deleted=unixepoch()-86400*? WHERE id=?",
                    params![days, n.id],
                )
                .unwrap();
        }
        assert_eq!(book.expire().unwrap(), 2);
        assert_eq!(book.list("", true).unwrap().len(), 2);
    }
    #[test]
    fn private_until_confirmed_and_stale_updates_fail() {
        let book = Notebook::open(":memory:").unwrap();
        let mut note = Note {
            body: "第一篇\n中文草稿".into(),
            ..Note::default()
        };
        book.save(&mut note, false).unwrap();
        assert!(book.for_summary().unwrap().is_empty());
        let mut stale = book.load(note.id).unwrap();
        note.include = true;
        book.save(&mut note, true).unwrap();
        assert!(book.for_summary().unwrap().is_empty());
        assert!(book.save(&mut stale, false).is_err());
        book.save(&mut note, false).unwrap();
        assert_eq!(book.for_summary().unwrap(), vec![note.body.clone()]);
        book.set_trash(&note, true).unwrap();
        assert!(book.for_summary().unwrap().is_empty());
        assert_eq!(book.list("中文", true).unwrap().len(), 1);
        book.set_trash(&book.load(note.id).unwrap(), false).unwrap();
        assert_eq!(book.list("草稿", false).unwrap().len(), 1);
    }
    #[test]
    fn pinned_first_and_drafts_are_independent() {
        let book = Notebook::open(":memory:").unwrap();
        let mut first = Note {
            body: "整理课件".into(),
            pinned: true,
            ..Note::default()
        };
        let mut second = Note {
            body: "课件反馈".into(),
            ..Note::default()
        };
        book.save(&mut first, false).unwrap();
        book.save(&mut second, true).unwrap();
        let rows = book.list("课件", false).unwrap();
        assert_eq!((rows.len(), rows[0].id), (2, first.id));
        assert!(book.load(second.id).unwrap().draft);
    }
}
