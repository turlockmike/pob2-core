//! GGG `quest_stats`: the one line PoB2 1.0 reads from it, the number of broken boss faces
//! (`ImportTabClass:ImportQuestRewardConfig`). Campaign rewards are passive tree nodes since 1.0.

use pob2_data::strip_markup;

/// `N Broken Boss Faces` (the `configBossFaceBroken` placeholder).
pub fn broken_boss_faces(quest_stats: &[String]) -> Option<f64> {
    quest_stats.iter().find_map(|line| {
        let line = strip_markup(line).trim().to_lowercase();
        line.strip_suffix(" broken boss faces")?.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_boss_faces_are_read_with_and_without_markup() {
        let stats = |l: &str| vec!["+30 to [Spirit|Spirit]".to_string(), l.to_string()];
        assert_eq!(broken_boss_faces(&stats("59 [BrokenFace|Broken Boss Faces]")), Some(59.0));
        assert_eq!(broken_boss_faces(&stats("7 Broken Boss Faces")), Some(7.0));
        assert_eq!(broken_boss_faces(&stats("+1 Charm Slot")), None);
    }
}
