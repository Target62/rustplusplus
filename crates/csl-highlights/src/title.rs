//! Human-readable highlight titles, e.g. "Triple kill · 1v3 clutch".

use csl_contracts::highlight::HighlightKind;

/// Maximum number of kinds named in a title.
pub const MAX_TITLE_PARTS: usize = 3;

pub fn kind_label(k: &HighlightKind) -> String {
    match k {
        HighlightKind::Kill => "Kill".to_owned(),
        HighlightKind::MultiKill { count } => match count {
            0 | 1 => "Kill".to_owned(),
            2 => "Double kill".to_owned(),
            3 => "Triple kill".to_owned(),
            4 => "Quad kill".to_owned(),
            5 => "Penta kill".to_owned(),
            n => format!("{n}-kill spree"),
        },
        HighlightKind::KillStreak { count } => format!("{count}-kill streak"),
        HighlightKind::Clutch { opponents } => format!("1v{opponents} clutch"),
        HighlightKind::TeamWipe { team_size } => format!("Team wipe ({team_size} players)"),
        HighlightKind::RoundWin => "Round win".to_owned(),
        HighlightKind::MatchWin => "Match win".to_owned(),
        HighlightKind::Headshot => "Headshot".to_owned(),
        HighlightKind::LongShot { distance_m } => format!("{:.0} m long shot", distance_m),
        HighlightKind::Manual => "Manual clip".to_owned(),
        HighlightKind::Unknown => "Highlight".to_owned(),
    }
}

/// Title from kinds ordered strongest first; at most [`MAX_TITLE_PARTS`] parts.
pub fn title(kinds: &[HighlightKind]) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(MAX_TITLE_PARTS);
    for k in kinds {
        let l = kind_label(k);
        if !parts.contains(&l) {
            parts.push(l);
        }
        if parts.len() == MAX_TITLE_PARTS {
            break;
        }
    }
    if parts.is_empty() {
        "Highlight".to_owned()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(
            title(&[
                HighlightKind::MultiKill { count: 3 },
                HighlightKind::Clutch { opponents: 3 },
            ]),
            "Triple kill · 1v3 clutch"
        );
        assert_eq!(
            title(&[
                HighlightKind::TeamWipe { team_size: 8 },
                HighlightKind::MultiKill { count: 6 },
                HighlightKind::LongShot { distance_m: 212.4 },
                HighlightKind::Headshot,
            ]),
            "Team wipe (8 players) · 6-kill spree · 212 m long shot"
        );
        assert_eq!(title(&[]), "Highlight");
        assert_eq!(title(&[HighlightKind::Kill, HighlightKind::Kill]), "Kill");
    }
}
