//! Auto mode (SPEC §6.7): a different random lyrics style for every song.

use crate::settings::model::LyricsStyle;

/// Style for the next song: random among `enabled`, never the `current`
/// one if another is available. `None` if nothing is enabled.
pub fn pick_style(
    current: LyricsStyle,
    enabled: &[LyricsStyle],
    random: u64,
) -> Option<LyricsStyle> {
    let others: Vec<LyricsStyle> = enabled.iter().copied().filter(|s| *s != current).collect();
    let pool = if others.is_empty() { enabled } else { &others };
    if pool.is_empty() {
        return None;
    }
    Some(pool[(random % pool.len() as u64) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;
    use LyricsStyle::*;

    #[test]
    fn never_repeats_when_others_exist() {
        let enabled = [Classic, Messages, Code];
        for r in 0..50 {
            assert_ne!(pick_style(Messages, &enabled, r), Some(Messages));
        }
    }

    #[test]
    fn uses_all_others() {
        let enabled = [Classic, Messages, Code];
        let picks: Vec<_> = (0..20)
            .filter_map(|r| pick_style(Messages, &enabled, r))
            .collect();
        assert!(picks.contains(&Classic) && picks.contains(&Code));
    }

    #[test]
    fn single_and_empty() {
        assert_eq!(pick_style(Code, &[Code], 7), Some(Code));
        assert_eq!(pick_style(Code, &[Classic], 7), Some(Classic));
        assert_eq!(pick_style(Code, &[], 7), None);
    }
}
