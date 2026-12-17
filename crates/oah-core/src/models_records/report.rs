use super::record::{self, ConfidenceBucket, Object, Presence, Runs, Value};
use serde::{Serialize, Serializer, ser::SerializeMap};
use std::fmt::Write;
use std::path::Path;

const NOTE: &str = "These counts show how tiers and models were chosen, not whether Jev's choices helped: no outcome or quality is compared.";
const BANDS: [&str; 10] = [
    "0.0", "0.1", "0.2", "0.3", "0.4", "0.5", "0.6", "0.7", "0.8", "0.9",
];

#[derive(Default)]
pub(super) struct CountsByName(Vec<(String, usize)>);

impl CountsByName {
    pub fn add(&mut self, key: impl AsRef<str> + Into<String>) {
        if let Some((_, hits)) = self.0.iter_mut().find(|(name, _)| name == key.as_ref()) {
            *hits += 1;
        } else {
            self.0.push((key.into(), 1));
        }
    }

    fn total(&self) -> usize {
        self.0.iter().map(|(_, count)| count).sum()
    }

    fn parts(&self) -> impl Iterator<Item = String> + '_ {
        self.0.iter().map(|(key, hits)| format!("{key} {hits}"))
    }

    fn summary(&self, label: &str) -> String {
        if self.0.is_empty() {
            return format!("0 {label}");
        }
        format!(
            "{} {label} ({})",
            self.total(),
            self.parts().collect::<Vec<_>>().join(", ")
        )
    }
}

impl Serialize for CountsByName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

#[derive(Default, Serialize)]
struct Records {
    run_folders: usize,
    read: usize,
    partial: usize,
    unreadable: CountsByName,
    skipped: CountsByName,
}

#[derive(Default, Serialize)]
struct Tally {
    values: CountsByName,
    none: usize,
    not_recorded: usize,
    unreadable: CountsByName,
}

impl Tally {
    fn add(&mut self, value: Result<Option<String>, &'static str>) {
        match value {
            Ok(Some(value)) => self.values.add(value),
            Ok(None) => self.none += 1,
            Err(reason) => self.unreadable.add(reason),
        }
    }

    fn field(
        &mut self,
        record: &Object<'_>,
        key: &str,
        feature: Presence,
        read: impl FnOnce(Value<'_>) -> Result<Option<String>, &'static str>,
    ) {
        match feature {
            Presence::Absent => self.not_recorded += 1,
            Presence::Partial => self.unreadable.add(record::INCONSISTENT),
            Presence::Complete => self.add(if record.value(key).null() {
                Ok(None)
            } else {
                read(record.value(key))
            }),
        }
    }

    fn text(&self) -> String {
        let mut parts: Vec<_> = self.values.parts().collect();
        add_count(&mut parts, "none", self.none);
        add_count(&mut parts, "not recorded", self.not_recorded);
        add_unreadable(&mut parts, &self.unreadable);
        finish(parts)
    }
}

#[derive(Serialize)]
struct ConfidenceTally {
    used: [usize; 10],
    #[serde(flatten)]
    other: OtherAnswer,
    no_confidence: usize,
    not_answered: usize,
    not_recorded: usize,
    unreadable: CountsByName,
}

#[derive(Serialize)]
enum OtherAnswer {
    #[serde(rename = "below-threshold")]
    Below([usize; 10]),
    #[serde(rename = "rejected")]
    Rejected([usize; 10]),
}

impl ConfidenceTally {
    fn new(other: OtherAnswer) -> Self {
        Self {
            used: [0; 10],
            other,
            no_confidence: 0,
            not_answered: 0,
            not_recorded: 0,
            unreadable: Default::default(),
        }
    }

    fn add(&mut self, record: &Object<'_>, feature: Presence, jev: bool) {
        match feature {
            Presence::Absent => self.not_recorded += 1,
            Presence::Partial => self.unreadable.add(record::INCONSISTENT),
            Presence::Complete => match record::confidence_band(record, jev) {
                Ok(ConfidenceBucket::NotAnswered) => self.not_answered += 1,
                Ok(ConfidenceBucket::NoConfidence) => self.no_confidence += 1,
                Ok(ConfidenceBucket::Band {
                    status: "used",
                    band,
                }) => self.used[band] += 1,
                Ok(ConfidenceBucket::Band { band, .. }) => match &mut self.other {
                    OtherAnswer::Below(hits) | OtherAnswer::Rejected(hits) => hits[band] += 1,
                },
                Err(reason) => self.unreadable.add(reason),
            },
        }
    }

    fn text(&self) -> String {
        let mut parts = Vec::new();
        let other = match &self.other {
            OtherAnswer::Below(hits) => ("below-threshold", hits),
            OtherAnswer::Rejected(hits) => ("rejected", hits),
        };
        for (name, counts) in [("used", &self.used), other] {
            for (band, &count) in BANDS.iter().zip(counts) {
                if count > 0 {
                    parts.push(format!("{name} {band} {count}"));
                }
            }
        }
        add_count(&mut parts, "no confidence", self.no_confidence);
        add_count(&mut parts, "not answered", self.not_answered);
        add_count(&mut parts, "not recorded", self.not_recorded);
        add_unreadable(&mut parts, &self.unreadable);
        finish(parts)
    }
}

fn add_count(parts: &mut Vec<String>, label: &str, count: usize) {
    if count > 0 {
        parts.push(format!("{label} {count}"));
    }
}

fn add_unreadable(parts: &mut Vec<String>, counts: &CountsByName) {
    if counts.total() > 0 {
        parts.push(format!(
            "unreadable {} ({})",
            counts.total(),
            counts.parts().collect::<Vec<_>>().join(", ")
        ));
    }
}

fn finish(parts: Vec<String>) -> String {
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(" · ")
    }
}

#[derive(Serialize)]
struct Counts {
    runs: usize,
    tier_source: Tally,
    jev_status: Tally,
    jev_vs_rule: Tally,
    jev_confidence: ConfidenceTally,
    model_judge: Tally,
    model_change: Tally,
    model_judge_confidence: ConfidenceTally,
    tier_floor_raised: Tally,
}

impl Default for Counts {
    fn default() -> Self {
        Self {
            runs: 0,
            tier_source: Default::default(),
            jev_status: Default::default(),
            jev_vs_rule: Default::default(),
            jev_confidence: ConfidenceTally::new(OtherAnswer::Below([0; 10])),
            model_judge: Default::default(),
            model_change: Default::default(),
            model_judge_confidence: ConfidenceTally::new(OtherAnswer::Rejected([0; 10])),
            tier_floor_raised: Default::default(),
        }
    }
}

impl Counts {
    fn unreadable(&self) -> usize {
        [
            &self.tier_source.unreadable,
            &self.jev_status.unreadable,
            &self.jev_vs_rule.unreadable,
            &self.jev_confidence.unreadable,
            &self.model_judge.unreadable,
            &self.model_change.unreadable,
            &self.model_judge_confidence.unreadable,
            &self.tier_floor_raised.unreadable,
        ]
        .into_iter()
        .map(CountsByName::total)
        .sum()
    }

    fn record(
        &mut self,
        record: &Object<'_>,
        [jev, judge, judge_confidence, floor]: [Presence; 4],
    ) {
        self.runs += 1;
        let tier_source = if record.get("tier_source").is_some() {
            Presence::Complete
        } else {
            Presence::Absent
        };
        self.tier_source
            .field(record, "tier_source", tier_source, |value| {
                record::closed(value, record::TIER_SOURCES).map(|word| Some(word.into()))
            });
        self.jev_status.field(record, "jev_status", jev, |value| {
            record::status(value, true).map(Some)
        });
        match jev {
            Presence::Absent => self.jev_vs_rule.not_recorded += 1,
            Presence::Partial => self.jev_vs_rule.unreadable.add(record::INCONSISTENT),
            Presence::Complete => self.jev_vs_rule.add(record::jev_vs_rule(record)),
        }
        self.jev_confidence.add(record, jev, true);
        self.model_judge
            .field(record, "model_judge", judge, |value| {
                record::status(value, false).map(Some)
            });
        self.model_change
            .field(record, "model_choice", judge, |value| {
                record::model_change(value).map(|word| word.map(str::to_owned))
            });
        self.model_judge_confidence
            .add(record, judge_confidence, false);
        self.tier_floor_raised
            .field(record, "tier_floor_raised", floor, |value| {
                record::flag(value).map(|flag| Some(flag.to_string()))
            });
    }

    fn text(&self, title: &str, out: &mut String) {
        writeln!(
            out,
            "{title}: {} run{}",
            self.runs,
            if self.runs == 1 { "" } else { "s" }
        )
        .unwrap();
        let lines = [
            ("tier source", self.tier_source.text()),
            ("jev difficulty", self.jev_status.text()),
            ("jev tier vs rule tier", self.jev_vs_rule.text()),
            ("jev confidence", self.jev_confidence.text()),
            ("model judge", self.model_judge.text()),
            (
                "pair that ran vs deterministic pair",
                self.model_change.text(),
            ),
            ("judge confidence", self.model_judge_confidence.text()),
            ("floor raised the tier", self.tier_floor_raised.text()),
        ];
        for (label, value) in lines {
            writeln!(out, "  {label}: {value}").unwrap();
        }
    }
}

#[derive(Serialize)]
struct Group {
    stage: &'static str,
    engine: &'static str,
    counts: Counts,
}

#[derive(Default, Serialize)]
struct WrittenBefore {
    model_judge: usize,
    jev_difficulty: usize,
    model_judge_confidence: usize,
    tier_floor_raised: usize,
}

#[derive(Serialize)]
pub(super) struct Report<'a> {
    format: usize,
    state: std::borrow::Cow<'a, str>,
    note: &'static str,
    bands: [&'static str; 10],
    records: Records,
    written_before: WrittenBefore,
    groups: Vec<Group>,
    totals: Counts,
}

impl<'a> Report<'a> {
    pub fn collect(state: &'a Path, runs: Runs) -> Self {
        let mut report = Self {
            format: 1,
            state: state.to_string_lossy(),
            note: NOTE,
            bands: BANDS,
            records: Records {
                run_folders: runs.folders.len(),
                skipped: runs.skipped,
                ..Default::default()
            },
            written_before: Default::default(),
            groups: Vec::new(),
            totals: Default::default(),
        };
        for path in runs.folders {
            if let Err(reason) = record::read_run(&path, |record, stage, engine| {
                report.add(record, stage, engine)
            }) {
                report.records.unreadable.add(reason);
            }
        }
        report.groups.sort_by_key(|group| {
            (
                record::STAGES
                    .iter()
                    .position(|stage| *stage == group.stage),
                group.engine,
            )
        });
        report
    }

    fn add(&mut self, record: &Object<'_>, stage: &'static str, engine: &'static str) {
        self.records.read += 1;
        let features = record::features(record);
        let before = &mut self.written_before;
        for (presence, prior) in features.into_iter().zip([
            &mut before.jev_difficulty,
            &mut before.model_judge,
            &mut before.model_judge_confidence,
            &mut before.tier_floor_raised,
        ]) {
            *prior += usize::from(presence == Presence::Absent);
        }
        let group = match self
            .groups
            .iter()
            .position(|group| (group.stage, group.engine) == (stage, engine))
        {
            Some(index) => &mut self.groups[index],
            None => {
                self.groups.push(Group {
                    stage,
                    engine,
                    counts: Counts::default(),
                });
                self.groups.last_mut().unwrap()
            }
        };
        group.counts.record(record, features);
        let unreadable = self.totals.unreadable();
        self.totals.record(record, features);
        self.records.partial += usize::from(self.totals.unreadable() > unreadable);
    }

    pub fn text(&self) -> String {
        let records = &self.records;
        let mut out = format!(
            "oah models report · {} run folders: {} read",
            records.run_folders, records.read
        );
        if records.partial > 0 {
            write!(
                out,
                " ({} with a value that could not be read)",
                records.partial
            )
            .unwrap();
        }
        write!(out, ", {}", records.unreadable.summary("unreadable")).unwrap();
        if records.skipped.total() > 0 {
            let parts = records.skipped.parts().collect::<Vec<_>>().join(", ");
            write!(
                out,
                " · skipped {} other entries ({parts})",
                records.skipped.total()
            )
            .unwrap();
        }
        writeln!(out, "\n{NOTE}").unwrap();
        if records.run_folders == 0 {
            writeln!(out, "no run records yet in {}", self.state).unwrap();
            return out;
        }
        let before = &self.written_before;
        writeln!(out, "written before this oah recorded them: judge confidence {} of {}, floor flag {} of {} · before Jev difficulty {}, before the model judge {}",
            before.model_judge_confidence, records.read, before.tier_floor_raised, records.read, before.jev_difficulty, before.model_judge).unwrap();
        for group in &self.groups {
            group
                .counts
                .text(&format!("{} · {}", group.stage, group.engine), &mut out);
        }
        self.totals.text("total", &mut out);
        out
    }
}
