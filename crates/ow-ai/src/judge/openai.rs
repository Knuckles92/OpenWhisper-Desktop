//! OpenAI's Decisions API (`POST /v1/decisions`): the same typed questions as Jev, in OpenAI's
//! request and answer shapes.

use serde_json::{Map, Value, json};

pub const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1/decisions";
pub const OPENAI_MODEL: &str = "gpt-6-luna";
const MAX_QUESTIONS: usize = 400;
const CHOICES: std::ops::RangeInclusive<usize> = 2..=255;
const LEVELS: std::ops::RangeInclusive<usize> = 2..=10;

fn words(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(other) => other.to_string(),
    }
}

fn or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() { fallback } else { text }
}

/// An option with its description, when it has one.
fn described(key: &str, value: &str, description: &str) -> Value {
    let mut out = json!({ key: value });
    if !description.is_empty() {
        out["description"] = json!(description);
    }
    out
}

fn question(name: &str, asked: &Value) -> Option<Value> {
    let mut instructions = words(asked.get("instructions"));
    let criteria = asked.get("criteria");
    match asked["type"].as_str()? {
        "noul" => {
            // Predicates take only instructions.
            let parts: Vec<String> = criteria
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| format!("{k}: {}", words(Some(v))))
                .collect();
            if !parts.is_empty() {
                if !instructions.is_empty() {
                    instructions.push('\n');
                }
                instructions.push_str(&format!("Criteria: {}", parts.join("; ")));
            }
            Some(json!({
                "type": "predicate",
                "name": name,
                "instructions": or(&instructions, "Is this true of the input?"),
            }))
        }
        "choice" => {
            let options: Vec<Value> = match criteria? {
                Value::Object(map) => map
                    .iter()
                    .map(|(value, about)| described("value", value, &words(Some(about))))
                    .collect(),
                Value::Array(list) => list
                    .iter()
                    .map(|value| described("value", &words(Some(value)), ""))
                    .collect(),
                _ => return None,
            };
            CHOICES.contains(&options.len()).then(|| {
                json!({
                    "type": "choice",
                    "name": name,
                    "instructions": or(&instructions, "Choose the option that best matches the input."),
                    "choices": options,
                })
            })
        }
        "score" => {
            let levels: Vec<Value> = criteria?
                .as_array()?
                .iter()
                .map(|level| match level.get("label") {
                    Some(label) => described(
                        "label",
                        &words(Some(label)),
                        &words(level.get("description")),
                    ),
                    None => described("label", &words(Some(level)), ""),
                })
                .collect();
            LEVELS.contains(&levels.len()).then(|| {
                json!({
                    "type": "score",
                    "name": name,
                    "instructions": or(&instructions, "Rate the input against the levels."),
                    "levels": levels,
                })
            })
        }
        _ => None,
    }
}

/// The request for `questions` about `state`, or `None` when OpenAI cannot take one of them.
pub(super) fn request(model: &str, state: &Value, questions: &Value) -> Option<Value> {
    let asked = questions.as_object()?;
    if asked.is_empty() || asked.len() > MAX_QUESTIONS {
        return None;
    }
    let as_json = |data: &Value| json!([{ "role": "user", "content": [{ "type": "input_json", "data": data }] }]);
    let input = match state {
        Value::String(_) => state.clone(),
        Value::Object(_) => as_json(state),
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_object) => {
            as_json(state)
        }
        other => Value::String(other.to_string()),
    };
    Some(json!({
        "model": model,
        "input": input,
        "questions": asked
            .iter()
            .map(|(name, q)| question(name, q))
            .collect::<Option<Vec<_>>>()?,
    }))
}

/// The answers in Jev's shape, for the same checks. `None` when any was refused, missing or of
/// the wrong type.
pub(super) fn answers(body: &Value, questions: &Value) -> Option<Value> {
    let asked = questions.as_object()?;
    let given = body["answers"].as_array()?;
    let mut out = Map::new();
    for answer in given {
        let name = answer["name"].as_str()?;
        let kind = asked.get(name)?["type"].as_str()?;
        let translated = match (kind, answer["type"].as_str()?) {
            ("noul", "predicate") => json!({ "type": "noul", "noul": answer["probability"] }),
            ("choice", "choice") => {
                let mut probabilities = Map::new();
                for entry in answer["probabilities"].as_array().into_iter().flatten() {
                    probabilities.insert(
                        entry["value"].as_str()?.to_owned(),
                        entry["probability"].clone(),
                    );
                }
                json!({
                    "type": "choice",
                    "choice": answer["choice"],
                    "confidence": answer["confidence"].as_f64().unwrap_or(0.0),
                    "probabilities": probabilities,
                })
            }
            ("score", "score") => json!({
                "type": "score",
                "score": answer["score"],
                "confidence": answer["confidence"].as_f64().unwrap_or(0.0),
            }),
            _ => return None,
        };
        if out.insert(name.to_owned(), translated).is_some() {
            return None;
        }
    }
    (out.len() == asked.len()).then(|| json!({ "answers": out }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_and_answers_are_translated_both_ways() {
        let questions = json!({
            "done": { "type": "noul", "instructions": "Is it done?", "criteria": { "yes": "shipped" } },
            "who": { "type": "choice", "instructions": "", "criteria": { "sam": "Sam", "none": null } },
        });
        let sent = request(
            OPENAI_MODEL,
            &json!({ "text": "Sam shipped it" }),
            &questions,
        )
        .unwrap();
        assert_eq!(sent["input"][0]["content"][0]["type"], "input_json");
        let find = |name: &str| {
            let all = sent["questions"].as_array().unwrap();
            all.iter().find(|q| q["name"] == name).unwrap().clone()
        };
        assert_eq!(find("done")["type"], "predicate");
        assert_eq!(
            find("done")["instructions"],
            "Is it done?\nCriteria: yes: shipped"
        );
        assert_eq!(find("who")["choices"].as_array().unwrap().len(), 2);

        let reply = json!({ "answers": [
            { "type": "predicate", "name": "done", "probability": 0.97 },
            { "type": "choice", "name": "who", "choice": "sam", "confidence": 0.9,
              "probabilities": [{ "value": "sam", "probability": 0.95 }, { "value": "none", "probability": 0.05 }] },
        ]});
        let jev = answers(&reply, &questions).unwrap();
        let checked = super::super::validate_answers(&jev, &questions).unwrap();
        assert_eq!(checked["done"], 0.97);
        assert_eq!(checked["who"]["choice"], "sam");

        let refused = json!({ "answers": [
            { "type": "refusal", "name": "done" }, reply["answers"][1],
        ]});
        assert!(answers(&refused, &questions).is_none());
        assert!(answers(&json!({ "answers": [reply["answers"][0]] }), &questions).is_none());
    }

    #[test]
    fn a_question_openai_cannot_take_stops_the_request() {
        let one_option = json!({ "q": { "type": "choice", "criteria": { "only": "one" } } });
        assert!(request(OPENAI_MODEL, &json!("text"), &one_option).is_none());
        assert!(request(OPENAI_MODEL, &json!("text"), &json!({})).is_none());
    }
}
