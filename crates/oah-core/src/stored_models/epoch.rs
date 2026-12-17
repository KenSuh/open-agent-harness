mod csv;

use crate::lease_document::benchmark_time as utc_micros;
use std::collections::BTreeMap;

pub(super) const TASKS: [&str; 7] = [
    "FrontierMath-Tiers-1-3-v2-Private",
    "FrontierMath-Tier-4-v2-Private",
    "Mystery Game Puzzles",
    "Furniture Assembly",
    "Chess Puzzles",
    "EBR-bench",
    "OTIS Mock AIME 2024-2025",
];
const COLUMNS: [&str; 5] = [
    "model",
    "started_at",
    "Status",
    "mean_score",
    "original_task_name",
];
type EpochScores = BTreeMap<String, BTreeMap<String, f64>>;

fn failed(why: String) -> String {
    format!("Epoch AI's data {why}")
}

fn max_effort_model(text: &str) -> Option<&str> {
    let id = text.strip_suffix("_max")?;
    let gpt = id
        .strip_prefix("gpt-")
        .and_then(|rest| rest.rsplit_once('-'))
        .is_some_and(|(version, family)| {
            !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && !family.is_empty()
                && family.bytes().all(|b| b.is_ascii_lowercase())
        });
    let claude = id
        .strip_prefix("claude-")
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(family, numbers)| {
            !family.is_empty()
                && family.bytes().all(|b| b.is_ascii_lowercase())
                && !numbers.is_empty()
                && numbers.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        });
    (gpt || claude).then_some(id)
}

fn parse_mean(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let digit_at = |at: usize| trimmed.as_bytes().get(at).is_some_and(u8::is_ascii_digit);
    let underscores_ok = trimmed
        .bytes()
        .enumerate()
        .all(|(at, b)| b != b'_' || (at > 0 && digit_at(at - 1) && digit_at(at + 1)));
    if !underscores_ok {
        return None;
    }
    let plain = trimmed.replace('_', "");
    plain.parse::<f64>().ok().filter(|value| value.is_finite())
}

pub(super) fn epoch_scores(data: &[u8]) -> Result<EpochScores, String> {
    let text = std::str::from_utf8(data).map_err(|_| failed("is not UTF-8 text".into()))?;
    let mut columns: Option<[usize; COLUMNS.len()]> = None;
    let mut latest: BTreeMap<(String, String), (i64, f64)> = BTreeMap::new();
    csv::records(text, |row| {
        let Some([model, started_at, status, mean, task]) = columns else {
            let header = COLUMNS.map(|name| row.iter().rposition(|value| value == name));
            if header.iter().any(Option::is_none) {
                let missing: Vec<_> = COLUMNS.into_iter().zip(header).filter_map(|(name, index)| index.is_none().then_some(name)).collect();
                return Err(format!("has no column {}", missing.join(", ")));
            }
            columns = Some(header.map(|index| index.expect("required column")));
            return Ok(());
        };
        let field = |index: usize| row.get(index).map_or("", String::as_str);
        let model = max_effort_model(field(model));
        let task_name = field(task);
        let task = TASKS.iter().find(|&&allowed| allowed == task_name);
        let mean = parse_mean(field(mean));
        let success = field(status) == "Success";
        let (Some(model), Some(&task), Some(mean), true) = (model, task, mean, success) else {
            return Ok(());
        };
        if !(0.0..=1.0).contains(&mean) {
            return Err(format!("says {model} scores {mean} on {task}, outside 0 to 1, so the scale may have changed"));
        }
        let started = field(started_at);
        let Some(moment) = utc_micros(started) else {
            let shown: String = started.chars().take(40).collect();
            return Err(format!("gives {model} on {task} the unreadable time {shown:?}"));
        };
        let key = (model.to_owned(), task.to_owned());
        if latest.get(&key).is_none_or(|(seen, _)| moment >= *seen) {
            latest.insert(key, (moment, mean));
        }
        Ok(())
    }).map_err(failed)?;
    if latest.is_empty() {
        return Err(failed("has no rows for the allowed tasks".into()));
    }
    let mut scores = EpochScores::new();
    for ((model, task), (_, mean)) in latest {
        scores.entry(model).or_default().insert(task, mean);
    }
    Ok(scores)
}
