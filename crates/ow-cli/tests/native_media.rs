//! Opt-in end-to-end CLI coverage. All audio comes from a synthetic spoken
//! fixture and the decoder runs on CPU in the actual CLI's child process.
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Set {name}")))
        .canonicalize()
        .unwrap()
}

fn convert(input: &Path, output: &Path, extension: &str) {
    let mut ffmpeg =
        Command::new(std::env::var_os("OPENWHISPER_FFMPEG").unwrap_or_else(|| "ffmpeg".into()));
    ffmpeg
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(input)
        .arg("-vn");
    match extension {
        "wav" | "wave" => {
            ffmpeg.args(["-f", "wav"]);
        }
        "mp4" | "mov" | "m4a" | "aac" => {
            ffmpeg.args(["-c:a", "aac", "-ar", "44100"]);
        }
        "wma" => {
            ffmpeg.args(["-c:a", "wmav2", "-ar", "44100"]);
        }
        "opus" | "webm" | "mkv" => {
            ffmpeg.args(["-c:a", "libopus"]);
        }
        _ => {}
    }
    assert!(
        ffmpeg.arg(output).status().unwrap().success(),
        "ffmpeg failed to encode {extension}"
    );
}

#[test]
#[ignore = "requires ffmpeg, a CPU speech component, GGUF and a synthetic spoken WAV"]
fn transcribe_all_supported_media_and_output_formats() {
    let root = tempfile::tempdir().unwrap();
    let spoken = fixture("OW_SPEECH_WAV");
    let runtime = fixture("OPENWHISPER_RUNTIME_DIR");
    let model = fixture("OW_PARAKEET_MODEL");
    let phrase = std::env::var("OW_EXPECTED_PHRASE").unwrap().to_lowercase();
    assert!(!phrase.trim().is_empty());
    for (index, extension) in ow_cli::transcribe::SUPPORTED_AUDIO_EXTENSIONS
        .iter()
        .enumerate()
    {
        let clip = root.path().join(format!("speech sample.{extension}"));
        convert(&spoken, &clip, extension);
        let format = ["txt", "json", "srt", "vtt"][index % 4];
        let output = Command::new(env!("CARGO_BIN_EXE_openwhisper-cli"))
            .current_dir(root.path())
            .env("OPENWHISPER_DATA_DIR", root.path())
            .arg("transcribe")
            .arg(&clip)
            .arg("--runtime-dir")
            .arg(&runtime)
            .arg("--model")
            .arg(&model)
            .args(["--device", "cpu", "--format", format])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{extension}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        let body = match format {
            "json" => {
                let result: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(result["source"], clip.to_string_lossy().as_ref());
                assert!(result["audio_processed_s"].as_f64().unwrap() > 0.);
                result["text"].as_str().unwrap().to_owned()
            }
            "srt" => {
                assert!(text.trim_start().starts_with("1\n") && text.contains(" --> "));
                text
            }
            "vtt" => {
                assert!(text.starts_with("WEBVTT") && text.contains(" --> "));
                text
            }
            _ => text,
        };
        assert!(
            body.to_lowercase().contains(&phrase),
            "{extension} ({format}): {body}"
        );
        println!("Decoded {extension} to {format}");
    }
}
