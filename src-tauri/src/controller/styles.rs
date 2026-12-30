//! Adapt Python category choices and extended desktop rules for the same picker.
use super::*;
use ow_ai::text::app_styles::{self as ai_styles, FocusIdentity};
use ow_db::{AppStyleOverride, UpsertAppStyle};

const SETTING_PREFIX: &str = "category:";

pub(super) fn identity(focus: &FocusSnapshot) -> FocusIdentity {
    FocusIdentity {
        app_id: focus.app_id.clone(),
        app_name: focus.app_name.clone(),
        window_title: Some(focus.window_title.clone()),
        is_self: focus.is_self,
    }
}

fn category_rule(name: String, category: &str) -> UiAppStyleRule {
    UiAppStyleRule {
        id: format!("{SETTING_PREFIX}{name}"),
        app_name: name,
        category: category.to_owned(),
        tone: "inherit".into(),
        custom_instruction: String::new(),
        enabled: true,
    }
}

impl UiAppStyleRule {
    pub(crate) fn style_category(&self) -> &'static str {
        ui_style_category_to_db(&self.category)
    }
}

impl AppController {
    pub(super) fn usage_category(&self, focus: &FocusSnapshot) -> Option<String> {
        let (style, _) = self.style_for_target(focus, &self.core_settings_snapshot())?;
        Some(ai_styles::category_str(style.category).into())
    }

    pub(super) fn style_for_target(
        &self,
        focus: &FocusSnapshot,
        settings: &AppSettings,
    ) -> Option<(ai_styles::AppStyle, String)> {
        let rules = self.app_style_rules(settings).ok()?;
        let active: Vec<_> = rules.iter().filter(|r| r.enabled).collect();
        let overrides: Vec<_> = active
            .iter()
            .map(|row| ai_styles::AppStyleOverride {
                match_pattern: row.app_name.clone(),
                category: ai_styles::parse_category(row.style_category())
                    .unwrap_or(ow_core::AppCategory::Other),
            })
            .collect();
        let (mut style, index) = ai_styles::matched_style(
            &identity(focus),
            focus.site_hint.as_deref(),
            &overrides,
            &ai_styles::resolve_tones(settings),
        )?;
        let mut instruction = String::new();
        if let Some(row) = index.map(|i| active[i]) {
            if let Some(tone) = ai_styles::parse_tone(ui_style_tone_to_db(&row.tone)) {
                style.tone = tone;
            }
            instruction = row.custom_instruction.trim().to_owned();
        }
        Some((style, instruction))
    }

    pub fn list_app_styles(&self) -> ControllerResult<Vec<UiAppStyleRule>> {
        self.app_style_rules(&self.core_settings_snapshot())
    }

    fn app_style_rules(&self, settings: &AppSettings) -> ControllerResult<Vec<UiAppStyleRule>> {
        let items = self.personalization.repo.app_styles().list(false)?;
        let labels = self
            .personalization
            .style_labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut rules: Vec<_> = items
            .into_iter()
            .map(|row| {
                let label_pair = labels.get(&row.id);
                db_style_to_ui(row, label_pair)
            })
            .collect();
        drop(labels);
        for item in ai_styles::resolve_overrides(settings) {
            if !rules
                .iter()
                .any(|r| r.app_name.to_lowercase() == item.match_pattern.to_lowercase())
            {
                rules.push(category_rule(
                    item.match_pattern,
                    ai_styles::category_str(item.category),
                ));
            }
        }
        Ok(rules)
    }

    pub fn upsert_app_style(
        &self,
        mut input: UiAppStyleRuleInput,
    ) -> ControllerResult<UiAppStyleRule> {
        input.app_name = input
            .app_name
            .trim()
            .chars()
            .take(ai_styles::MAX_STYLE_MATCH_CHARS)
            .collect();
        let db_category = ui_style_category_to_db(&input.category);
        let db_tone = ui_style_tone_to_db(&input.tone);
        // Ordinary category assignments use the same settings as Python and MCP.
        // Store a separate row only for extra options or a temporarily disabled rule.
        if input.enabled && db_tone == "inherit" && input.custom_instruction.trim().is_empty() {
            let category = ai_styles::parse_category(db_category)
                .ok_or_else(|| ControllerError::InvalidInput("Choose a style.".into()))?;
            self.edit_settings(|doc| ai_styles::set_override(doc, &input.app_name, category))?;
            self.personalization
                .repo
                .app_styles()
                .delete_by_pattern(&input.app_name)?;
            return Ok(category_rule(input.app_name, db_category));
        }
        let saved = self
            .personalization
            .repo
            .app_styles()
            .upsert(UpsertAppStyle {
                app_pattern: input.app_name,
                category: db_category.to_owned(),
                tone: db_tone.to_owned(),
                custom_prompt: Some(input.custom_instruction),
                enabled: input.enabled,
            })?;
        let label_pair = {
            let mut labels = self
                .personalization
                .style_labels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            labels.insert(saved.id.clone(), (input.category, input.tone));
            labels.get(&saved.id).cloned()
        };
        self.persist_personalize_ui_meta();
        Ok(db_style_to_ui(saved, label_pair.as_ref()))
    }

    pub fn delete_app_style(&self, id: &str) -> ControllerResult<bool> {
        if let Some(name) = id.strip_prefix(SETTING_PREFIX) {
            let mut found = false;
            self.edit_settings(|doc| {
                found = ai_styles::resolve_overrides(doc)
                    .iter()
                    .any(|o| o.match_pattern == name);
                if found {
                    ai_styles::remove_override(doc, name);
                }
                Ok(())
            })?;
            return Ok(found);
        }
        let db = self.personalization.repo.app_styles();
        if let Some(row) = db.get(id)? {
            // An earlier Python or MCP choice for the same name must not
            // reappear after deleting an extended rule.
            if ai_styles::resolve_overrides(&self.core_settings_snapshot())
                .iter()
                .any(|o| o.match_pattern.to_lowercase() == row.app_pattern.to_lowercase())
            {
                self.edit_settings(|doc| {
                    ai_styles::remove_override(doc, &row.app_pattern);
                    Ok(())
                })?;
            }
        }
        let deleted = db.delete(id)?;
        self.personalization
            .style_labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.persist_personalize_ui_meta();
        Ok(deleted)
    }
}

fn ui_style_category_to_db(cat: &str) -> &'static str {
    match cat.trim().to_ascii_lowercase().as_str() {
        "email" => "email",
        "personal" => "personal",
        "chat" | "code" | "docs" | "work" => "work",
        _ => "other",
    }
}

fn ui_style_tone_to_db(tone: &str) -> &'static str {
    match tone.trim().to_ascii_lowercase().as_str() {
        "casual" => "casual",
        "very_casual" => "very_casual",
        "inherit" => "inherit",
        _ => "formal",
    }
}

fn db_style_to_ui(
    row: AppStyleOverride,
    label_override: Option<&(String, String)>,
) -> UiAppStyleRule {
    let (category, tone) = match label_override {
        Some((cat, t)) => (cat.clone(), t.clone()),
        None => (row.category, row.tone),
    };
    UiAppStyleRule {
        id: row.id,
        app_name: row.app_pattern,
        category,
        tone,
        custom_instruction: row.custom_prompt.unwrap_or_default(),
        enabled: row.enabled,
    }
}
