//! Clocks shared by the first native frames and the desktop canvas.
//! The recording meter freezes on Stop. Processing and transcription
//! share a clock, so changing speed doesn't restart the finish.
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackKind {
    Processing,
    Transcribing,
    Cleaning,
    Rewriting,
    Canceled,
    Copied,
    Enabled,
    Disabled,
    Done,
    Notice,
    Language,
}

impl FeedbackKind {
    pub fn working(self) -> bool {
        matches!(self, Self::Processing | Self::Transcribing)
    }

    pub fn cleaning(self) -> bool {
        matches!(self, Self::Cleaning | Self::Rewriting)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Feedback {
    #[serde(skip)]
    pub kind: FeedbackKind,
    #[serde(skip)]
    pub label: String,
    #[serde(skip)]
    pub language: String,
    #[serde(skip)]
    pub duration: Option<f64>,
    pub from_label: String,
    pub elapsed: f64,
    pub work_elapsed: f64,
    pub work_clock: f64,
    pub work_rate: f64,
}

impl Feedback {
    /// The message is the existing overlay:state event. An unrecognized
    /// state retains its usual renderer and never creates a second timer.
    pub fn start(
        event: &Value,
        previous: Option<&Self>,
        expires: Option<Duration>,
    ) -> Option<Self> {
        use FeedbackKind::*;
        let text = |key: &str, default: &'static str| {
            event[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(default)
        };
        let (kind, label) = match event["state"].as_str()? {
            "Processing" if event["processingStage"] == "transcribing" => {
                (Transcribing, "Transcribing...")
            }
            "Processing" => (Processing, text("processingLabel", "Processing...")),
            "CleaningUp" if event["cleaningLabel"] == "Rewriting..." => (Rewriting, "Rewriting..."),
            "CleaningUp" => (Cleaning, text("cleaningLabel", "Cleaning up...")),
            "MomentCanceled" => (Canceled, "Canceled"),
            "MomentCopied" => (Copied, "Copied!"),
            "MomentEnabled" => (Enabled, "Enabled"),
            "MomentDisabled" => (Disabled, "Disabled"),
            "MomentNotice" if event["noticeDone"] == true => (Done, text("noticeText", "Done")),
            "MomentNotice" => (Notice, text("noticeText", "")),
            "Error" => (Notice, text("errorMessage", "Error")),
            "MomentLanguage" => (
                Language,
                event["languageName"]
                    .as_str()
                    .unwrap_or_else(|| text("languageCode", "English")),
            ),
            _ => return None,
        };
        let work = previous.filter(|p| p.kind.working() && (kind.working() || kind == Cleaning));
        let from_label = work
            .filter(|p| p.label != label)
            .map_or_else(String::new, |p| p.label.clone());
        Some(Self {
            kind,
            label: label.into(),
            language: if kind == Language {
                text("languageCode", "EN").to_uppercase()
            } else {
                String::new()
            },
            duration: expires.map(|d| d.as_secs_f64()),
            from_label,
            elapsed: 0.,
            work_elapsed: work.map_or(0., |p| p.work_elapsed),
            work_clock: work.map_or(0., |p| p.work_clock),
            work_rate: work.map_or(1., |p| p.work_rate),
        })
    }

    pub fn advance(&mut self, delta: Duration) {
        let dt = delta.as_secs_f64();
        self.elapsed += dt;
        if self.kind.working() {
            let step = dt.min(0.1);
            self.work_elapsed += step;
            let target = if self.kind == FeedbackKind::Transcribing {
                1.7
            } else {
                1.
            };
            self.work_rate += (target - self.work_rate) * (1. - (-step / 0.3).exp());
            self.work_clock += step * self.work_rate;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn handoff_keeps_the_rate_and_snapshot_until_cleanup() {
        let mut f = Feedback::start(
            &json!({"state":"Processing","processingLabel":"Retrying..."}),
            None,
            None,
        )
        .unwrap();
        for _ in 0..7 {
            f.advance(Duration::from_millis(100));
        }
        let mut t = Feedback::start(
            &json!({"state":"Processing","processingStage":"transcribing"}),
            Some(&f),
            None,
        )
        .unwrap();
        assert_eq!(t.from_label, "Retrying...");
        assert_eq!(t.work_clock, f.work_clock);
        t.advance(Duration::from_millis(100));
        assert!(t.work_clock > 0.8 && t.work_rate > 1. && t.work_rate < 1.7);
        let mut c = Feedback::start(&json!({"state":"CleaningUp"}), Some(&t), None).unwrap();
        assert_eq!(c.from_label, "Transcribing...");
        c.advance(Duration::from_millis(300));
        assert_eq!(c.work_clock, t.work_clock);
        assert_eq!(c.elapsed, 0.3);
        let r = Feedback::start(
            &json!({"state":"CleaningUp","cleaningLabel":"Rewriting..."}),
            Some(&t),
            None,
        )
        .unwrap();
        assert!(r.from_label.is_empty());
        assert_eq!(r.work_clock, 0.);
    }

    #[test]
    fn moments_start_fresh_and_have_no_continuing_work() {
        let c = Feedback::start(
            &json!({"state":"MomentCanceled"}),
            None,
            Some(Duration::from_millis(1200)),
        )
        .unwrap();
        assert_eq!(c.duration, Some(1.2));
        assert_eq!(c.kind, FeedbackKind::Canceled);
        let l = Feedback::start(
            &json!({"state":"MomentLanguage","languageCode":"de"}),
            Some(&c),
            None,
        )
        .unwrap();
        assert_eq!(l.language, "DE");
        assert_eq!(l.label, "de");
        assert!(l.from_label.is_empty());
        assert!(Feedback::start(&json!({"state":"Hidden"}), Some(&c), None).is_none());
    }
}
