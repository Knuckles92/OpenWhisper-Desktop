//! Personalization repositories: personal dictionary terms, voice snippets,
//! cleanup rules, and per-app writing style overrides.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connection::Database;
use crate::error::{DbError, DbResult};
use crate::fts::{format_utc, parse_utc};

/// Valid OpenWhisper app categories for writing styles.
pub const VALID_APP_CATEGORIES: &[&str] = &["email", "work", "personal", "other"];

/// Valid OpenWhisper tones for writing styles.
pub const VALID_APP_TONES: &[&str] = &["formal", "casual", "very_casual", "inherit"];

const MAX_PHRASE_CHARS: usize = 128;
const MAX_TRIGGER_CHARS: usize = 60;
const MIN_TRIGGER_CHARS: usize = 2;
const MAX_EXPANSION_CHARS: usize = 10_000;

/// Unified facade exposing all personalization repositories over one [`Database`].
#[derive(Debug, Clone)]
pub struct PersonalizeRepository {
    db: Database,
}

impl PersonalizeRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Older Rust profiles may have imported words and snippets already.
    /// Claim rules separately, in the same transaction as their initial rows.
    pub fn import_python_rules(&self, rules: &[String]) -> DbResult<usize> {
        if rules.is_empty() {
            return Ok(0);
        }
        self.db.with_tx(|tx| {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS python_list_imports (
                collection TEXT PRIMARY KEY NOT NULL, imported_at TEXT NOT NULL
            )",
            )?;
            let now = Utc::now();
            if tx.execute(
                "INSERT OR IGNORE INTO python_list_imports(collection, imported_at)
                 VALUES ('transcript_cleanup_rules', ?1)",
                [format_utc(now)],
            )? == 0
            {
                return Ok(0);
            }
            let mut inserted = 0;
            for (index, instruction) in rules
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .enumerate()
            {
                let timestamp = format_utc(now + chrono::Duration::milliseconds(index as i64));
                inserted += tx.execute(
                    "INSERT INTO cleanup_rules (id, name, instruction, created_at, updated_at)
                     SELECT ?1, ?2, ?3, ?4, ?4
                     WHERE NOT EXISTS (SELECT 1 FROM cleanup_rules WHERE trim(instruction)=?3)",
                    params![
                        Uuid::new_v4().to_string(),
                        format!("Learned rule {}", index + 1),
                        instruction,
                        timestamp
                    ],
                )?;
            }
            Ok(inserted)
        })
    }

    /// Read and merge against one transaction snapshot. The language-specific
    /// planner returns only rules completely represented by the resulting word.
    pub fn move_spelling_rules(
        &self,
        apply: bool,
        plan: impl FnOnce(
            Vec<DictionaryTerm>,
            Vec<CleanupRule>,
        ) -> Vec<(String, ow_core::DictionaryEntry)>,
    ) -> DbResult<Vec<String>> {
        self.db.with_tx(|tx| {
            let words = tx.prepare(
                "SELECT id, phrase, replacement, case_sensitive, starred, learned, protected, notes, created_at, updated_at
                 FROM dictionary_terms ORDER BY starred DESC, created_at DESC, id ASC"
            )?.query_map([], row_to_dictionary_term)?.collect::<Result<Vec<_>, _>>()?;
            let rules = tx.prepare(
                "SELECT id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at
                 FROM cleanup_rules WHERE enabled=1 AND app_scope IS NULL AND pattern IS NULL
                 ORDER BY priority ASC, created_at ASC, id ASC"
            )?.query_map([], row_to_cleanup_rule)?.collect::<Result<Vec<_>, _>>()?;
            let moves = plan(words, rules);
            if apply {
                for (id, word) in &moves {
                    word.validate().map_err(|err| DbError::Validation(err.to_string()))?;
                    let phrase = if word.heard.is_empty() { word.term.to_lowercase() } else { word.heard.join(", ") };
                    tx.execute(
                        "INSERT INTO dictionary_terms (id, phrase, phrase_lower, replacement, starred, learned, protected, created_at, updated_at)
                         VALUES (?1,?2,?3,?4,?5,0,?6,?7,?7)
                         ON CONFLICT(id) DO UPDATE SET phrase=excluded.phrase, phrase_lower=excluded.phrase_lower,
                         replacement=excluded.replacement, learned=0, updated_at=excluded.updated_at",
                        params![word.id, phrase, phrase.to_lowercase(), word.term, word.starred, word.protected, format_utc(Utc::now())],
                    )?;
                    if tx.execute("DELETE FROM cleanup_rules WHERE id=?1 AND enabled=1 AND app_scope IS NULL AND pattern IS NULL", [id])? != 1 {
                        return Err(DbError::Validation("The spelling rules changed. Try again.".into()));
                    }
                }
            }
            Ok(moves.into_iter().map(|(id, _)| id).collect())
        })
    }

    /// Seed a Python profile's lists once, keeping edits and deletions in SQLite thereafter.
    /// The receipt is local to an imported database, and commits with the imported rows.
    /// No change to the source settings file or to the existing application schema version.
    pub fn import_python_lists(
        &self,
        words: &[ow_core::domain::DictionaryEntry],
        snippets: &[ow_core::domain::SnippetEntry],
    ) -> DbResult<(usize, usize)> {
        use ow_core::domain::{MAX_DICTIONARY_TERMS, MAX_SNIPPETS};
        if words.is_empty() && snippets.is_empty() {
            return Ok((0, 0));
        }
        self.db.with_tx(|tx| {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS python_list_imports (
                collection TEXT PRIMARY KEY NOT NULL, imported_at TEXT NOT NULL
            )")?;
            let now = Utc::now();
            let claim = |name: &str| tx.execute(
                "INSERT OR IGNORE INTO python_list_imports(collection, imported_at) VALUES(?1, ?2)",
                params![name, format_utc(now)]);
            let mut inserted_words = 0;
            let mut inserted_snippets = 0;
            if !words.is_empty() && claim("dictation_dictionary")? == 1 {
                let mut spellings = tx.prepare("SELECT replacement FROM dictionary_terms")?
                    .query_map([], |row| row.get::<_, String>(0).map(|s| s.to_lowercase()))?
                    .collect::<Result<std::collections::HashSet<_>, _>>()?;
                let count: usize = tx.query_row("SELECT COUNT(*) FROM dictionary_terms", [], |row| row.get(0))?;
                for (index, word) in words.iter().enumerate() {
                    if count + inserted_words >= MAX_DICTIONARY_TERMS { break; }
                    let key = word.term.to_lowercase();
                    if word.validate().is_err() || spellings.contains(&key) { continue; }
                    let phrase = if word.heard.is_empty() { key.clone() } else { word.heard.join(", ") };
                    let stamp = format_utc(now - chrono::Duration::milliseconds(index as i64));
                    let changed = tx.execute(
                        "INSERT OR IGNORE INTO dictionary_terms
                         (id, phrase, phrase_lower, replacement, starred, learned, protected, created_at, updated_at)
                         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8)",
                        params![word.id, phrase, phrase.to_lowercase(), word.term, word.starred, word.learned, word.protected, stamp])?;
                    if changed == 1 { spellings.insert(key); inserted_words += 1; }
                }
            }
            // A prior Rust import may have saved the words without Python's New badges.
            // Restore those badges once, and only for untouched matching learned entries.
            if !words.is_empty() && claim("dictation_dictionary_reviews")? == 1 {
                ensure_correction_reviews(tx)?;
                for word in words.iter().filter(|w| w.learned && w.new) {
                    tx.execute(
                        "INSERT OR IGNORE INTO dictionary_reviews (term_id)
                         SELECT id FROM dictionary_terms WHERE id=?1 AND replacement=?2
                         AND learned=1 AND starred=0 AND created_at=updated_at",
                        params![word.id, word.term],
                    )?;
                }
            }
            if !snippets.is_empty() && claim("dictation_snippets")? == 1 {
                let count: usize = tx.query_row("SELECT COUNT(*) FROM snippets", [], |row| row.get(0))?;
                for (index, snippet) in snippets.iter().enumerate() {
                    if count + inserted_snippets >= MAX_SNIPPETS { break; }
                    if snippet.validate().is_err() { continue; }
                    let stamp = format_utc(now - chrono::Duration::milliseconds(index as i64));
                    inserted_snippets += tx.execute(
                        "INSERT OR IGNORE INTO snippets
                         (id, trigger, trigger_norm, expansion, formatted, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                        params![snippet.id, snippet.trigger, normalize_trigger(&snippet.trigger),
                            snippet.text, snippet.formatted, stamp])?;
                }
            }
            Ok((inserted_words, inserted_snippets))
        })
    }

    #[must_use]
    pub fn dictionary(&self) -> DictionaryRepository {
        DictionaryRepository::new(self.db.clone())
    }

    #[must_use]
    pub fn snippets(&self) -> SnippetRepository {
        SnippetRepository::new(self.db.clone())
    }

    #[must_use]
    pub fn cleanup_rules(&self) -> CleanupRuleRepository {
        CleanupRuleRepository::new(self.db.clone())
    }

    #[must_use]
    pub fn app_styles(&self) -> AppStyleRepository {
        AppStyleRepository::new(self.db.clone())
    }
}

// =============================================================================
// Dictionary terms
// =============================================================================

/// A personal dictionary term mapping a heard phrase to a canonical replacement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictionaryTerm {
    pub id: String,
    pub phrase: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub starred: bool,
    pub learned: bool,
    pub protected: bool,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for inserting a new dictionary term.
#[derive(Debug, Clone, Default)]
pub struct NewDictionaryTerm {
    pub phrase: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub starred: bool,
    pub learned: bool,
    pub protected: bool,
    pub notes: Option<String>,
}

/// Partial update for an existing dictionary term.
#[derive(Debug, Clone, Default)]
pub struct DictionaryTermUpdate {
    pub phrase: Option<String>,
    pub replacement: Option<String>,
    pub case_sensitive: Option<bool>,
    pub starred: Option<bool>,
    pub learned: Option<bool>,
    pub protected: Option<bool>,
    pub notes: Option<Option<String>>,
}

/// Repository for `dictionary_terms`.
#[derive(Debug, Clone)]
pub struct DictionaryRepository {
    db: Database,
}

// Older profiles have no review table. Create it on the first correction or
// import, never on read. Edits through MCP or rule conversion count as review
// too, while a protected-only update may be automatic.
fn ensure_correction_reviews(tx: &rusqlite::Transaction<'_>) -> DbResult<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS dictionary_reviews (
            term_id TEXT PRIMARY KEY NOT NULL REFERENCES dictionary_terms(id) ON DELETE CASCADE
         );
         CREATE TRIGGER IF NOT EXISTS dictionary_review_after_edit
         AFTER UPDATE ON dictionary_terms
         WHEN NEW.learned=0 OR NEW.starred<>OLD.starred
         BEGIN DELETE FROM dictionary_reviews WHERE term_id=NEW.id; END;",
    )?;
    Ok(())
}

fn has_correction_reviews(conn: &rusqlite::Connection) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='dictionary_reviews')",
        [],
        |r| r.get(0),
    )?)
}

impl DictionaryRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn pending_corrections(&self) -> DbResult<std::collections::HashSet<String>> {
        self.db.with_conn(|conn| {
            if !has_correction_reviews(conn)? {
                return Ok(Default::default());
            }
            let mut stmt = conn.prepare("SELECT term_id FROM dictionary_reviews")?;
            Ok(stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?)
        })
    }

    pub fn keep_corrections(&self) -> DbResult<usize> {
        self.db.with_tx(|tx| {
            if !has_correction_reviews(tx)? {
                return Ok(0);
            }
            Ok(tx.execute("DELETE FROM dictionary_reviews", [])?)
        })
    }

    /// A stale Undo must never delete a word already kept, starred or edited.
    pub fn undo_correction(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            if !has_correction_reviews(tx)? {
                return Ok(false);
            }
            Ok(tx.execute(
                "DELETE FROM dictionary_terms WHERE id=?1 AND learned=1
                 AND EXISTS(SELECT 1 FROM dictionary_reviews WHERE term_id=?1)",
                [id],
            )? == 1)
        })
    }

    /// Add a new dictionary term. Different terms may share a spoken variant.
    pub fn add(&self, input: NewDictionaryTerm) -> DbResult<DictionaryTerm> {
        let phrase = validate_phrase(&input.phrase, "phrase")?;
        let replacement = validate_phrase(&input.replacement, "replacement")?;
        let phrase_lower = phrase.to_lowercase();
        let now = Utc::now();
        let now_str = format_utc(now);
        let id = Uuid::new_v4().to_string();

        self.db.with_tx(|tx| {
            check_dictionary_duplicate(tx, &replacement, input.case_sensitive, None)?;
            let count: usize =
                tx.query_row("SELECT COUNT(*) FROM dictionary_terms", [], |row| {
                    row.get(0)
                })?;
            if count >= ow_core::domain::MAX_DICTIONARY_TERMS {
                return Err(DbError::Validation(
                    "Your dictionary is full. Remove a word first.".into(),
                ));
            }
            tx.execute(
                r#"
                INSERT INTO dictionary_terms (
                    id, phrase, phrase_lower, replacement, case_sensitive,
                    starred, learned, protected, notes, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                "#,
                params![
                    id,
                    phrase,
                    phrase_lower,
                    replacement,
                    i64::from(input.case_sensitive),
                    i64::from(input.starred),
                    i64::from(input.learned),
                    i64::from(input.protected),
                    input.notes,
                    now_str,
                    now_str,
                ],
            )?;
            if input.learned && !input.starred {
                ensure_correction_reviews(tx)?;
                tx.execute("INSERT INTO dictionary_reviews(term_id) VALUES (?1)", [&id])?;
            }
            Ok(())
        })?;

        Ok(DictionaryTerm {
            id,
            phrase,
            replacement,
            case_sensitive: input.case_sensitive,
            starred: input.starred,
            learned: input.learned,
            protected: input.protected,
            notes: input.notes,
            created_at: now,
            updated_at: now,
        })
    }

    /// Fetch a dictionary term by ID.
    pub fn get(&self, id: &str) -> DbResult<Option<DictionaryTerm>> {
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT id, phrase, replacement, case_sensitive, starred, learned, protected, notes, created_at, updated_at
                FROM dictionary_terms
                WHERE id = ?1
                "#,
                params![id],
                row_to_dictionary_term,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Promote a correction without overwriting a user's own variants or notes.
    pub fn learn_spelling(&self, word: &str, protected: bool) -> DbResult<Option<DictionaryTerm>> {
        let key = word.to_lowercase();
        if let Some(current) = self
            .list()?
            .into_iter()
            .find(|entry| entry.replacement.to_lowercase() == key)
        {
            if protected && !current.protected {
                return self
                    .update(
                        &current.id,
                        DictionaryTermUpdate {
                            protected: Some(true),
                            ..Default::default()
                        },
                    )
                    .map(Some);
            }
            return Ok(None);
        }
        self.add(NewDictionaryTerm {
            phrase: key,
            replacement: word.to_owned(),
            learned: true,
            protected,
            ..Default::default()
        })
        .map(Some)
    }

    /// List all dictionary terms (starred first, then newest first).
    pub fn list(&self) -> DbResult<Vec<DictionaryTerm>> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, phrase, replacement, case_sensitive, starred, learned, protected, notes, created_at, updated_at
                FROM dictionary_terms
                ORDER BY starred DESC, created_at DESC, id ASC
                "#,
            )?;
            let rows = stmt.query_map([], row_to_dictionary_term)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Substring search across dictionary phrases, replacements, and notes.
    pub fn search(&self, query: &str) -> DbResult<Vec<DictionaryTerm>> {
        let needle = query.trim();
        if needle.is_empty() {
            return self.list();
        }
        let pattern = escape_like_pattern(needle);
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, phrase, replacement, case_sensitive, starred, learned, protected, notes, created_at, updated_at
                FROM dictionary_terms
                WHERE LOWER(phrase) LIKE LOWER(?1) ESCAPE '\'
                   OR LOWER(replacement) LIKE LOWER(?1) ESCAPE '\'
                   OR LOWER(COALESCE(notes, '')) LIKE LOWER(?1) ESCAPE '\'
                ORDER BY starred DESC, created_at DESC
                "#,
            )?;
            let rows = stmt.query_map(params![pattern], row_to_dictionary_term)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Update an existing dictionary term.
    pub fn update(&self, id: &str, changes: DictionaryTermUpdate) -> DbResult<DictionaryTerm> {
        self.db.with_tx(|tx| {
            let mut term = tx
                .query_row(
                    r#"
                    SELECT id, phrase, replacement, case_sensitive, starred, learned, protected, notes, created_at, updated_at
                    FROM dictionary_terms
                    WHERE id = ?1
                    "#,
                    params![id],
                    row_to_dictionary_term,
                )
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "dictionary_term",
                    id: id.to_owned(),
                })?;

            if let Some(phrase) = changes.phrase {
                term.phrase = validate_phrase(&phrase, "phrase")?;
            }
            if let Some(replacement) = changes.replacement {
                term.replacement = validate_phrase(&replacement, "replacement")?;
            }
            if let Some(cs) = changes.case_sensitive {
                term.case_sensitive = cs;
            }
            if let Some(starred) = changes.starred {
                term.starred = starred;
            }
            if let Some(learned) = changes.learned {
                term.learned = learned;
            }
            if let Some(protected) = changes.protected {
                term.protected = protected;
            }
            if let Some(notes) = changes.notes {
                term.notes = notes;
            }

            let phrase_lower = term.phrase.to_lowercase();
            check_dictionary_duplicate(tx, &term.replacement, term.case_sensitive, Some(id))?;

            term.updated_at = Utc::now();
            let updated_str = format_utc(term.updated_at);

            tx.execute(
                r#"
                UPDATE dictionary_terms
                SET phrase = ?1, phrase_lower = ?2, replacement = ?3,
                    case_sensitive = ?4, starred = ?5, learned = ?6,
                    protected = ?7, notes = ?8, updated_at = ?9
                WHERE id = ?10
                "#,
                params![
                    term.phrase,
                    phrase_lower,
                    term.replacement,
                    i64::from(term.case_sensitive),
                    i64::from(term.starred),
                    i64::from(term.learned),
                    i64::from(term.protected),
                    term.notes,
                    updated_str,
                    term.id,
                ],
            )?;
            Ok(term)
        })
    }

    /// Delete a dictionary term by ID. Returns `true` if deleted.
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute("DELETE FROM dictionary_terms WHERE id = ?1", params![id])?;
            Ok(affected > 0)
        })
    }
}

fn check_dictionary_duplicate(
    tx: &rusqlite::Transaction<'_>,
    replacement: &str,
    case_sensitive: bool,
    exclude_id: Option<&str>,
) -> DbResult<()> {
    // The replacement is the word being taught. Several words can sound
    // alike, in which case Star determines the winner during dictation.
    // Scan the bounded library so Unicode names also match outside ASCII.
    let key = replacement.to_lowercase();
    let mut stmt = tx.prepare("SELECT id, replacement, case_sensitive FROM dictionary_terms")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)? != 0,
        ))
    })?;
    for row in rows {
        let (existing_id, existing, existing_cs) = row?;
        if exclude_id == Some(existing_id.as_str()) {
            continue;
        }
        if existing == replacement
            || ((!case_sensitive || !existing_cs) && existing.to_lowercase() == key)
        {
            return Err(DbError::Duplicate {
                kind: "dictionary_term",
                value: replacement.to_owned(),
            });
        }
    }
    Ok(())
}

// =============================================================================
// Snippets
// =============================================================================

/// A voice snippet mapping a spoken trigger phrase to an expansion string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub id: String,
    pub trigger: String,
    pub expansion: String,
    pub enabled: bool,
    pub formatted: bool,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a new snippet.
#[derive(Debug, Clone)]
pub struct NewSnippet {
    pub trigger: String,
    pub expansion: String,
    pub enabled: bool,
    pub formatted: bool,
    pub notes: Option<String>,
}

impl Default for NewSnippet {
    fn default() -> Self {
        Self {
            trigger: String::new(),
            expansion: String::new(),
            enabled: true,
            formatted: false,
            notes: None,
        }
    }
}

/// Partial update for an existing snippet.
#[derive(Debug, Clone, Default)]
pub struct SnippetUpdate {
    pub trigger: Option<String>,
    pub expansion: Option<String>,
    pub enabled: Option<bool>,
    pub formatted: Option<bool>,
    pub notes: Option<Option<String>>,
}

/// Repository for `snippets`.
#[derive(Debug, Clone)]
pub struct SnippetRepository {
    db: Database,
}

impl SnippetRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Add a new snippet. Validates trigger and expansion and rejects duplicate triggers.
    pub fn add(&self, input: NewSnippet) -> DbResult<Snippet> {
        let (trigger, trigger_norm) = validate_snippet_trigger(&input.trigger)?;
        let expansion = validate_snippet_expansion(&input.expansion)?;
        let now = Utc::now();
        let now_str = format_utc(now);
        let id = Uuid::new_v4().to_string();

        self.db.with_tx(|tx| {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM snippets WHERE trigger_norm = ?1 LIMIT 1",
                    params![trigger_norm],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_some() {
                return Err(DbError::Duplicate {
                    kind: "snippet",
                    value: trigger.clone(),
                });
            }

            tx.execute(
                r#"
                INSERT INTO snippets (
                    id, trigger, trigger_norm, expansion, enabled, formatted, notes, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                "#,
                params![
                    id,
                    trigger,
                    trigger_norm,
                    expansion,
                    i64::from(input.enabled),
                    i64::from(input.formatted),
                    input.notes,
                    now_str,
                    now_str,
                ],
            )?;
            Ok(())
        })?;

        Ok(Snippet {
            id,
            trigger,
            expansion,
            enabled: input.enabled,
            formatted: input.formatted,
            notes: input.notes,
            created_at: now,
            updated_at: now,
        })
    }

    /// Fetch a snippet by ID.
    pub fn get(&self, id: &str) -> DbResult<Option<Snippet>> {
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT id, trigger, expansion, enabled, formatted, notes, created_at, updated_at
                FROM snippets
                WHERE id = ?1
                "#,
                params![id],
                row_to_snippet,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Look up a snippet by its normalized trigger phrase (case- and whitespace-insensitive).
    pub fn find_by_trigger(&self, trigger: &str) -> DbResult<Option<Snippet>> {
        let norm = normalize_trigger(trigger);
        if norm.is_empty() {
            return Ok(None);
        }
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT id, trigger, expansion, enabled, formatted, notes, created_at, updated_at
                FROM snippets
                WHERE trigger_norm = ?1
                "#,
                params![norm],
                row_to_snippet,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// List snippets (optionally only enabled ones), oldest first.
    pub fn list(&self, enabled_only: bool) -> DbResult<Vec<Snippet>> {
        self.db.with_conn(|conn| {
            let sql = if enabled_only {
                "SELECT id, trigger, expansion, enabled, formatted, notes, created_at, updated_at \
                 FROM snippets WHERE enabled = 1 ORDER BY created_at ASC, id ASC"
            } else {
                "SELECT id, trigger, expansion, enabled, formatted, notes, created_at, updated_at \
                 FROM snippets ORDER BY created_at ASC, id ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], row_to_snippet)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Update an existing snippet.
    pub fn update(&self, id: &str, changes: SnippetUpdate) -> DbResult<Snippet> {
        self.db.with_tx(|tx| {
            let mut snippet = tx
                .query_row(
                    r#"
                    SELECT id, trigger, expansion, enabled, formatted, notes, created_at, updated_at
                    FROM snippets WHERE id = ?1
                    "#,
                    params![id],
                    row_to_snippet,
                )
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "snippet",
                    id: id.to_owned(),
                })?;

            if let Some(trigger) = changes.trigger {
                let (clean, _) = validate_snippet_trigger(&trigger)?;
                snippet.trigger = clean;
            }
            if let Some(expansion) = changes.expansion {
                snippet.expansion = validate_snippet_expansion(&expansion)?;
            }
            if let Some(enabled) = changes.enabled {
                snippet.enabled = enabled;
            }
            if let Some(formatted) = changes.formatted {
                snippet.formatted = formatted;
            }
            if let Some(notes) = changes.notes {
                snippet.notes = notes;
            }

            let trigger_norm = normalize_trigger(&snippet.trigger);
            let conflict: Option<String> = tx
                .query_row(
                    "SELECT id FROM snippets WHERE trigger_norm = ?1 AND id != ?2 LIMIT 1",
                    params![trigger_norm, id],
                    |row| row.get(0),
                )
                .optional()?;
            if conflict.is_some() {
                return Err(DbError::Duplicate {
                    kind: "snippet",
                    value: snippet.trigger.clone(),
                });
            }

            snippet.updated_at = Utc::now();
            let updated_str = format_utc(snippet.updated_at);

            tx.execute(
                r#"
                UPDATE snippets
                SET trigger = ?1, trigger_norm = ?2, expansion = ?3,
                    enabled = ?4, formatted = ?5, notes = ?6, updated_at = ?7
                WHERE id = ?8
                "#,
                params![
                    snippet.trigger,
                    trigger_norm,
                    snippet.expansion,
                    i64::from(snippet.enabled),
                    i64::from(snippet.formatted),
                    snippet.notes,
                    updated_str,
                    snippet.id,
                ],
            )?;
            Ok(snippet)
        })
    }

    /// Toggle whether a snippet is enabled.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> DbResult<Snippet> {
        self.update(
            id,
            SnippetUpdate {
                enabled: Some(enabled),
                ..Default::default()
            },
        )
    }

    /// Delete a snippet by ID.
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute("DELETE FROM snippets WHERE id = ?1", params![id])?;
            Ok(affected > 0)
        })
    }
}

// =============================================================================
// Cleanup rules
// =============================================================================

/// A user-defined text cleanup rule (regex/literal replacement and/or LLM prompt instruction).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupRule {
    pub id: String,
    pub name: String,
    pub pattern: Option<String>,
    pub replacement: Option<String>,
    pub instruction: Option<String>,
    pub enabled: bool,
    pub priority: i64,
    pub app_scope: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a new cleanup rule.
#[derive(Debug, Clone)]
pub struct NewCleanupRule {
    pub name: String,
    pub pattern: Option<String>,
    pub replacement: Option<String>,
    pub instruction: Option<String>,
    pub enabled: bool,
    pub priority: i64,
    pub app_scope: Option<String>,
}

impl Default for NewCleanupRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            pattern: None,
            replacement: None,
            instruction: None,
            enabled: true,
            priority: 0,
            app_scope: None,
        }
    }
}

/// Partial update for an existing cleanup rule.
#[derive(Debug, Clone, Default)]
pub struct CleanupRuleUpdate {
    pub name: Option<String>,
    pub pattern: Option<Option<String>>,
    pub replacement: Option<Option<String>>,
    pub instruction: Option<Option<String>>,
    pub enabled: Option<bool>,
    pub priority: Option<i64>,
    pub app_scope: Option<Option<String>>,
}

/// Repository for `cleanup_rules`.
#[derive(Debug, Clone)]
pub struct CleanupRuleRepository {
    db: Database,
}

fn validate_instruction(
    conn: &rusqlite::Connection,
    text: &str,
    editing: Option<&str>,
) -> DbResult<()> {
    let key = text.trim().to_lowercase();
    if key.is_empty() {
        return Err(DbError::Validation("Type or dictate a rule first.".into()));
    }
    let mut stmt = conn.prepare(
        "SELECT instruction FROM cleanup_rules WHERE pattern IS NULL AND app_scope IS NULL
         AND (?1 IS NULL OR id<>?1)",
    )?;
    let rows = stmt.query_map([editing], |row| row.get::<_, Option<String>>(0))?;
    let mut count = 0;
    for row in rows {
        if row?.is_some_and(|s| s.trim().to_lowercase() == key) {
            return Err(DbError::Validation("That rule already exists.".into()));
        }
        count += 1;
    }
    let limit = ow_core::domain::MAX_CLEANUP_RULES;
    if editing.is_none() && count >= limit {
        return Err(DbError::Validation(format!(
            "Rule limit reached ({limit})."
        )));
    }
    Ok(())
}

impl CleanupRuleRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Validate before sending user text for polishing. Check again on save
    /// under the write lock because the approved wording or library can change.
    pub fn check_instruction(&self, text: &str) -> DbResult<()> {
        self.db
            .with_conn(|conn| validate_instruction(conn, text, None))
    }

    /// Add a new cleanup rule. Requires a non-empty `name` and at least one of
    /// `pattern` or `instruction`.
    pub fn add(&self, input: NewCleanupRule) -> DbResult<CleanupRule> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(DbError::Validation(
                "cleanup rule name must not be empty".to_owned(),
            ));
        }
        let has_pattern = input
            .pattern
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_instruction = input
            .instruction
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_pattern && !has_instruction {
            return Err(DbError::Validation(
                "cleanup rule must provide a pattern or an instruction".to_owned(),
            ));
        }

        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            if input.pattern.is_none() && input.app_scope.is_none() {
                validate_instruction(tx, input.instruction.as_deref().unwrap_or_default(), None)?;
            }
            tx.execute(
                r#"
                INSERT INTO cleanup_rules (
                    id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                "#,
                params![
                    id,
                    name,
                    input.pattern,
                    input.replacement,
                    input.instruction,
                    i64::from(input.enabled),
                    input.priority,
                    input.app_scope,
                    now_str,
                    now_str,
                ],
            )?;
            Ok(())
        })?;

        Ok(CleanupRule {
            id,
            name,
            pattern: input.pattern,
            replacement: input.replacement,
            instruction: input.instruction,
            enabled: input.enabled,
            priority: input.priority,
            app_scope: input.app_scope,
            created_at: now,
            updated_at: now,
        })
    }

    /// Fetch a cleanup rule by ID.
    pub fn get(&self, id: &str) -> DbResult<Option<CleanupRule>> {
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at
                FROM cleanup_rules
                WHERE id = ?1
                "#,
                params![id],
                row_to_cleanup_rule,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// List cleanup rules ordered by `priority ASC, created_at ASC`.
    pub fn list(&self, enabled_only: bool) -> DbResult<Vec<CleanupRule>> {
        self.db.with_conn(|conn| {
            let sql = if enabled_only {
                "SELECT id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at \
                 FROM cleanup_rules WHERE enabled = 1 ORDER BY priority ASC, created_at ASC, id ASC"
            } else {
                "SELECT id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at \
                 FROM cleanup_rules ORDER BY priority ASC, created_at ASC, id ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], row_to_cleanup_rule)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// List enabled rules that apply globally (`app_scope IS NULL`) or match `app_name`.
    pub fn list_for_app(&self, app_name: &str) -> DbResult<Vec<CleanupRule>> {
        let trimmed = app_name.trim();
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at
                FROM cleanup_rules
                WHERE enabled = 1
                  AND (app_scope IS NULL OR app_scope = '' OR LOWER(app_scope) = LOWER(?1))
                ORDER BY priority ASC, created_at ASC, id ASC
                "#,
            )?;
            let rows = stmt.query_map(params![trimmed], row_to_cleanup_rule)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Update an existing cleanup rule.
    pub fn update(&self, id: &str, changes: CleanupRuleUpdate) -> DbResult<CleanupRule> {
        self.db.with_tx(|tx| {
            let mut rule = tx
                .query_row(
                    r#"
                    SELECT id, name, pattern, replacement, instruction, enabled, priority, app_scope, created_at, updated_at
                    FROM cleanup_rules WHERE id = ?1
                    "#,
                    params![id],
                    row_to_cleanup_rule,
                )
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "cleanup_rule",
                    id: id.to_owned(),
                })?;

            if let Some(name) = changes.name {
                let n = name.trim();
                if n.is_empty() {
                    return Err(DbError::Validation(
                        "cleanup rule name must not be empty".to_owned(),
                    ));
                }
                rule.name = n.to_owned();
            }
            if let Some(pattern) = changes.pattern {
                rule.pattern = pattern;
            }
            if let Some(replacement) = changes.replacement {
                rule.replacement = replacement;
            }
            if let Some(instruction) = changes.instruction {
                if rule.pattern.is_none() && rule.app_scope.is_none() && instruction != rule.instruction {
                    validate_instruction(tx, instruction.as_deref().unwrap_or_default(), Some(id))?;
                }
                rule.instruction = instruction;
            }
            if let Some(enabled) = changes.enabled {
                rule.enabled = enabled;
            }
            if let Some(priority) = changes.priority {
                rule.priority = priority;
            }
            if let Some(app_scope) = changes.app_scope {
                rule.app_scope = app_scope;
            }

            rule.updated_at = Utc::now();
            let updated_str = format_utc(rule.updated_at);

            tx.execute(
                r#"
                UPDATE cleanup_rules
                SET name = ?1, pattern = ?2, replacement = ?3, instruction = ?4,
                    enabled = ?5, priority = ?6, app_scope = ?7, updated_at = ?8
                WHERE id = ?9
                "#,
                params![
                    rule.name,
                    rule.pattern,
                    rule.replacement,
                    rule.instruction,
                    i64::from(rule.enabled),
                    rule.priority,
                    rule.app_scope,
                    updated_str,
                    rule.id,
                ],
            )?;
            Ok(rule)
        })
    }

    /// Delete a cleanup rule by ID.
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute("DELETE FROM cleanup_rules WHERE id = ?1", params![id])?;
            Ok(affected > 0)
        })
    }
}

// =============================================================================
// App style overrides (`app_styles`)
// =============================================================================

/// Per-application writing style override (category, tone, optional custom prompt).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStyleOverride {
    pub id: String,
    pub app_pattern: String,
    pub category: String,
    pub tone: String,
    pub custom_prompt: Option<String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating or updating an app style override.
#[derive(Debug, Clone)]
pub struct UpsertAppStyle {
    pub app_pattern: String,
    pub category: String,
    pub tone: String,
    pub custom_prompt: Option<String>,
    pub enabled: bool,
}

impl Default for UpsertAppStyle {
    fn default() -> Self {
        Self {
            app_pattern: String::new(),
            category: "other".to_owned(),
            tone: "formal".to_owned(),
            custom_prompt: None,
            enabled: true,
        }
    }
}

/// Repository for `app_styles`.
#[derive(Debug, Clone)]
pub struct AppStyleRepository {
    db: Database,
}

impl AppStyleRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Insert or update an app style override keyed case-insensitively by `app_pattern`.
    pub fn upsert(&self, input: UpsertAppStyle) -> DbResult<AppStyleOverride> {
        let app_pattern = input.app_pattern.trim().to_owned();
        if app_pattern.is_empty() {
            return Err(DbError::Validation(
                "app_pattern must not be empty".to_owned(),
            ));
        }
        let category = input.category.trim().to_ascii_lowercase();
        if !VALID_APP_CATEGORIES.contains(&category.as_str()) {
            return Err(DbError::Validation(format!(
                "invalid app style category `{category}`; expected one of: {}",
                VALID_APP_CATEGORIES.join(", ")
            )));
        }
        let tone = input.tone.trim().to_ascii_lowercase();
        if !VALID_APP_TONES.contains(&tone.as_str()) {
            return Err(DbError::Validation(format!(
                "invalid app style tone `{tone}`; expected one of: {}",
                VALID_APP_TONES.join(", ")
            )));
        }

        let app_pattern_lower = app_pattern.to_lowercase();
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT id, created_at FROM app_styles WHERE app_pattern_lower = ?1",
                    params![app_pattern_lower],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            if let Some((existing_id, created_raw)) = existing {
                tx.execute(
                    r#"
                    UPDATE app_styles
                    SET app_pattern = ?1, category = ?2, tone = ?3,
                        custom_prompt = ?4, enabled = ?5, updated_at = ?6
                    WHERE id = ?7
                    "#,
                    params![
                        app_pattern,
                        category,
                        tone,
                        input.custom_prompt,
                        i64::from(input.enabled),
                        now_str,
                        existing_id,
                    ],
                )?;
                Ok(AppStyleOverride {
                    id: existing_id,
                    app_pattern,
                    category,
                    tone,
                    custom_prompt: input.custom_prompt,
                    enabled: input.enabled,
                    created_at: parse_utc(&created_raw).unwrap_or(now),
                    updated_at: now,
                })
            } else {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    r#"
                    INSERT INTO app_styles (
                        id, app_pattern, app_pattern_lower, category, tone, custom_prompt, enabled, created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                    "#,
                    params![
                        id,
                        app_pattern,
                        app_pattern_lower,
                        category,
                        tone,
                        input.custom_prompt,
                        i64::from(input.enabled),
                        now_str,
                        now_str,
                    ],
                )?;
                Ok(AppStyleOverride {
                    id,
                    app_pattern,
                    category,
                    tone,
                    custom_prompt: input.custom_prompt,
                    enabled: input.enabled,
                    created_at: now,
                    updated_at: now,
                })
            }
        })
    }

    /// Fetch an app style override by ID.
    pub fn get(&self, id: &str) -> DbResult<Option<AppStyleOverride>> {
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT id, app_pattern, category, tone, custom_prompt, enabled, created_at, updated_at
                FROM app_styles WHERE id = ?1
                "#,
                params![id],
                row_to_app_style,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Look up an enabled style override for `app_pattern` (case-insensitive exact match).
    pub fn find_for_app(&self, app_pattern: &str) -> DbResult<Option<AppStyleOverride>> {
        let lower = app_pattern.trim().to_lowercase();
        if lower.is_empty() {
            return Ok(None);
        }
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT id, app_pattern, category, tone, custom_prompt, enabled, created_at, updated_at
                FROM app_styles
                WHERE app_pattern_lower = ?1 AND enabled = 1
                "#,
                params![lower],
                row_to_app_style,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// List all app style overrides (newest updated first).
    pub fn list(&self, enabled_only: bool) -> DbResult<Vec<AppStyleOverride>> {
        self.db.with_conn(|conn| {
            let sql = if enabled_only {
                "SELECT id, app_pattern, category, tone, custom_prompt, enabled, created_at, updated_at \
                 FROM app_styles WHERE enabled = 1 ORDER BY updated_at DESC, id ASC"
            } else {
                "SELECT id, app_pattern, category, tone, custom_prompt, enabled, created_at, updated_at \
                 FROM app_styles ORDER BY updated_at DESC, id ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], row_to_app_style)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Delete an app style override by ID.
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute("DELETE FROM app_styles WHERE id = ?1", params![id])?;
            Ok(affected > 0)
        })
    }

    /// Delete an app style override by its `app_pattern` (case-insensitive).
    pub fn delete_by_pattern(&self, app_pattern: &str) -> DbResult<bool> {
        let lower = app_pattern.trim().to_lowercase();
        if lower.is_empty() {
            return Ok(false);
        }
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "DELETE FROM app_styles WHERE app_pattern_lower = ?1",
                params![lower],
            )?;
            Ok(affected > 0)
        })
    }
}

// =============================================================================
// Internal helpers
// =============================================================================

fn validate_phrase(raw: &str, field: &str) -> DbResult<String> {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return Err(DbError::Validation(format!("{field} must not be empty")));
    }
    // The phrase column can hold five comma-separated "sounds like" spellings.
    let limit = if field == "phrase" {
        use ow_core::domain::{MAX_DICTIONARY_HEARD_VARIANTS, MAX_DICTIONARY_TERM_CHARS};
        MAX_DICTIONARY_HEARD_VARIANTS * (MAX_DICTIONARY_TERM_CHARS + 2) - 2
    } else {
        MAX_PHRASE_CHARS
    };
    if cleaned.chars().count() > limit {
        return Err(DbError::Validation(format!(
            "{field} must be at most {limit} characters"
        )));
    }
    Ok(cleaned)
}

fn normalize_trigger(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn validate_snippet_trigger(raw: &str) -> DbResult<(String, String)> {
    let trimmed = raw.trim();
    let norm = normalize_trigger(trimmed);
    let len = norm.chars().count();
    if !(MIN_TRIGGER_CHARS..=MAX_TRIGGER_CHARS).contains(&len) {
        return Err(DbError::Validation(format!(
            "snippet trigger must be {MIN_TRIGGER_CHARS}-{MAX_TRIGGER_CHARS} characters"
        )));
    }
    Ok((trimmed.to_owned(), norm))
}

fn validate_snippet_expansion(raw: &str) -> DbResult<String> {
    if raw.trim().is_empty() {
        return Err(DbError::Validation(
            "snippet expansion must not be empty".to_owned(),
        ));
    }
    if raw.chars().count() > MAX_EXPANSION_CHARS {
        return Err(DbError::Validation(format!(
            "snippet expansion must be at most {MAX_EXPANSION_CHARS} characters"
        )));
    }
    Ok(raw.to_owned())
}

fn escape_like_pattern(needle: &str) -> String {
    let mut out = String::with_capacity(needle.len() + 2);
    out.push('%');
    for ch in needle.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

fn row_to_dictionary_term(row: &Row<'_>) -> rusqlite::Result<DictionaryTerm> {
    let created_raw: String = row.get(8)?;
    let updated_raw: String = row.get(9)?;
    Ok(DictionaryTerm {
        id: row.get(0)?,
        phrase: row.get(1)?,
        replacement: row.get(2)?,
        case_sensitive: row.get::<_, i64>(3)? != 0,
        starred: row.get::<_, i64>(4)? != 0,
        learned: row.get::<_, i64>(5)? != 0,
        protected: row.get::<_, i64>(6)? != 0,
        notes: row.get(7)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_snippet(row: &Row<'_>) -> rusqlite::Result<Snippet> {
    let created_raw: String = row.get(6)?;
    let updated_raw: String = row.get(7)?;
    Ok(Snippet {
        id: row.get(0)?,
        trigger: row.get(1)?,
        expansion: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        formatted: row.get::<_, i64>(4)? != 0,
        notes: row.get(5)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_cleanup_rule(row: &Row<'_>) -> rusqlite::Result<CleanupRule> {
    let created_raw: String = row.get(8)?;
    let updated_raw: String = row.get(9)?;
    Ok(CleanupRule {
        id: row.get(0)?,
        name: row.get(1)?,
        pattern: row.get(2)?,
        replacement: row.get(3)?,
        instruction: row.get(4)?,
        enabled: row.get::<_, i64>(5)? != 0,
        priority: row.get(6)?,
        app_scope: row.get(7)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_app_style(row: &Row<'_>) -> rusqlite::Result<AppStyleOverride> {
    let created_raw: String = row.get(6)?;
    let updated_raw: String = row.get(7)?;
    Ok(AppStyleOverride {
        id: row.get(0)?,
        app_pattern: row.get(1)?,
        category: row.get(2)?,
        tone: row.get(3)?,
        custom_prompt: row.get(4)?,
        enabled: row.get::<_, i64>(5)? != 0,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}
