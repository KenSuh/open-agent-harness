use oah_core::Coded;
use std::{ascii, fmt, slice};

const ORDINARY: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const AUTO_EFFORT_CAP: &str = "high";

pub fn rank(label: Option<&str>) -> Option<usize> {
    let label = label?;
    ORDINARY.iter().position(|&ordinary| ordinary == label)
}

pub fn auto_cap_rank() -> usize {
    rank(Some(AUTO_EFFORT_CAP)).expect("AUTO_EFFORT_CAP is an ordinary level")
}

/// Clamp an optional user-configured effort cap so automatic selection never exceeds `high`.
pub fn effective_auto_cap(cap: Option<&str>) -> &str {
    let max_rank = auto_cap_rank();
    match cap.and_then(|label| rank(Some(label)).map(|level_rank| (label, level_rank))) {
        Some((label, level_rank)) if level_rank <= max_rank => label,
        _ => AUTO_EFFORT_CAP,
    }
}

/// Clamp an automatic effort/floor value above `high` down to `high`.
/// Symbolic `"highest"` stays `"highest"` so `resolve` validates model metadata fail-closed;
/// non-ordinary labels such as `"ultra"` stay unchanged so `runnable` refuses them under the cap.
pub fn cap_auto_effort(requested: &str) -> &str {
    let max_rank = auto_cap_rank();
    match rank(Some(requested)) {
        Some(level_rank) if level_rank > max_rank => AUTO_EFFORT_CAP,
        _ => requested,
    }
}

/// Clamp a static effort label (where no model metadata list is resolved, e.g. agent files or
/// native review profiles) so automatic selection never emits `xhigh`, `max`, `ultra`, or `highest`.
pub fn cap_auto_label(requested: &str) -> &str {
    if requested == "highest" || requested == "ultra" {
        return AUTO_EFFORT_CAP;
    }
    cap_auto_effort(requested)
}

pub fn highest(levels: Option<&[&str]>) -> Option<&'static str> {
    let levels = levels?;
    let max_rank = auto_cap_rank();
    ORDINARY[..=max_rank]
        .iter()
        .copied()
        .rev()
        .find(|label| levels.contains(label))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metadata {
    Listed,
    Missing,
}

impl Metadata {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Listed => "listed",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct EffortResolution<'a> {
    pub requested: &'a str,
    pub launch: &'a str,
    pub levels: Option<&'a [&'a str]>,
    pub metadata: Metadata,
}

#[derive(Debug)]
pub enum EffortError<'a> {
    Invalid {
        requested: &'a str,
    },
    MetadataMissing {
        model: &'a str,
    },
    Unsupported {
        model: &'a str,
        requested: &'a str,
        levels: &'a [&'a str],
    },
}

impl Coded for EffortError<'_> {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid { .. } => "OAH_EFFORT_INVALID",
            Self::MetadataMissing { .. } => "OAH_EFFORT_METADATA_MISSING",
            Self::Unsupported { .. } => "OAH_EFFORT_UNSUPPORTED",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Invalid { requested } => format!(
                "effort {} is not a valid level name; set the tier's effort in .oah/config.toml \
                 to a level such as high, or to highest",
                invalid_label_repr(requested)
            ),
            Self::MetadataMissing { model } => format!(
                "no ordinary reasoning levels are known for {model}, so 'highest' cannot be \
                 resolved and oah never guesses a maximum; run `oah models --refresh` after \
                 updating the CLI's model metadata, or set an explicit model and a literal \
                 effort for this tier in .oah/config.toml"
            ),
            Self::Unsupported {
                model,
                requested,
                levels,
            } => format!(
                "{model} supports {}, not {requested}; set the tier's effort in \
                 .oah/config.toml to one of those levels, or to highest",
                levels.join(", ")
            ),
        }
    }
}

impl fmt::Display for EffortError<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for EffortError<'_> {}

fn invalid_label_repr(label: &str) -> String {
    // shortcut: Python repr for ASCII, match Python's Unicode escapes before public usage.
    if !label.is_ascii() {
        return format!("{label:?}");
    }
    let quote = if label.contains('\'') && !label.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut repr = String::from(quote);
    for byte in label.bytes() {
        let character = char::from(byte);
        match character {
            '\'' | '"' => {
                if character == quote {
                    repr.push('\\');
                }
                repr.push(character);
            }
            _ => repr.extend(ascii::escape_default(byte).map(char::from)),
        }
    }
    repr.push(quote);
    repr
}

fn valid_label(label: &str) -> bool {
    let [first, rest @ ..] = label.as_bytes() else {
        return false;
    };
    first.is_ascii_lowercase()
        && rest.len() <= 31
        && rest
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

pub fn resolve<'a>(
    requested: &'a str,
    levels: Option<&'a [&'a str]>,
    model: Option<&'a str>,
) -> Result<EffortResolution<'a>, EffortError<'a>> {
    if !valid_label(requested) {
        return Err(EffortError::Invalid { requested });
    }
    let model = model.unwrap_or("the model");
    let levels = levels.filter(|levels| !levels.is_empty());
    let launch = match (requested, levels) {
        ("highest", levels) => highest(levels).ok_or(EffortError::MetadataMissing { model })?,
        (_, Some(levels)) if !levels.contains(&requested) => {
            return Err(EffortError::Unsupported {
                model,
                requested,
                levels,
            });
        }
        _ => requested,
    };
    Ok(EffortResolution {
        requested,
        launch,
        levels,
        metadata: if levels.is_some() {
            Metadata::Listed
        } else {
            Metadata::Missing
        },
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Runnable<'a> {
    Launch { launch: &'a str, comparable: bool },
    Unsupported,
    CapBelowFloor,
}

pub fn runnable<'a>(
    levels: &'a [&'a str],
    requested: &'a str,
    floor: &str,
    cap: Option<&str>,
) -> Runnable<'a> {
    let (Ok(request), Ok(floor)) = (
        resolve(requested, Some(levels), None),
        resolve(floor, Some(levels), None),
    ) else {
        return Runnable::Unsupported;
    };
    let mut launch = request.launch;
    let (Some(launch_rank), Some(floor_rank)) = (rank(Some(launch)), rank(Some(floor.launch)))
    else {
        return if cap.is_none() {
            Runnable::Launch {
                launch,
                comparable: false,
            }
        } else {
            Runnable::Unsupported
        };
    };
    if launch_rank < floor_rank {
        return Runnable::Unsupported;
    }
    if let Some(cap) = cap {
        let Some(cap_rank) = rank(Some(cap)) else {
            return Runnable::Unsupported;
        };
        if launch_rank > cap_rank {
            let candidates = if levels.is_empty() {
                slice::from_ref(&cap)
            } else {
                levels
            };
            let clamped = (floor_rank..=cap_rank)
                .rev()
                .map(|rank| ORDINARY[rank])
                .find(|level| candidates.contains(level));
            let Some(clamped) = clamped else {
                return Runnable::CapBelowFloor;
            };
            launch = clamped;
        }
    }
    Runnable::Launch {
        launch,
        comparable: true,
    }
}
