//! Wall order options (Bambu's `wall_sequence`, `PrintConfig.cpp`).

use crate::RawConfig;

/// `wall_sequence`: the order of an island's walls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WallSequence {
    /// `inner wall/outer wall` (Bambu's default).
    #[default]
    InnerOuter,
    /// `outer wall/inner wall`.
    OuterInner,
    /// `inner-outer-inner wall`: the second wall, then the outer wall, then
    /// the first inner wall.
    InnerOuterInner,
}

impl WallSequence {
    /// The option's value in Bambu's spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "inner wall/outer wall" => Some(Self::InnerOuter),
            "outer wall/inner wall" => Some(Self::OuterInner),
            "inner-outer-inner wall" => Some(Self::InnerOuterInner),
            _ => None,
        }
    }

    /// Bambu's `handle_legacy` for `wall_infill_order` (PrintConfig.cpp):
    /// its wall part becomes `wall_sequence`. The `infill/...` values also
    /// set `is_infill_first` on load (Config.cpp), which nudl does not read.
    #[must_use]
    pub fn from_legacy_wall_infill_order(value: &str) -> Option<Self> {
        match value {
            "inner wall/outer wall/infill" | "infill/inner wall/outer wall" => Some(Self::InnerOuter),
            "outer wall/inner wall/infill" | "infill/outer wall/inner wall" => Some(Self::OuterInner),
            "inner-outer-inner wall/infill" => Some(Self::InnerOuterInner),
            // Bambu renames the key and keeps the value, which then is no
            // valid `wall_sequence` and falls back to the default.
            _ => None,
        }
    }

    /// `wall_sequence`, else the legacy `wall_infill_order`, else the
    /// default. An unknown value is the default (Bambu substitutes it).
    pub(crate) fn from_raw(raw: &RawConfig) -> Self {
        if let Some(v) = raw.str("wall_sequence") {
            return Self::parse(v).unwrap_or_default();
        }
        raw.str("wall_infill_order")
            .and_then(Self::from_legacy_wall_infill_order)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_legacy_keys() {
        assert_eq!(WallSequence::parse("outer wall/inner wall"), Some(WallSequence::OuterInner));
        assert_eq!(WallSequence::parse("inner-outer-inner wall"), Some(WallSequence::InnerOuterInner));
        assert_eq!(WallSequence::parse("inner wall/outer wall"), Some(WallSequence::InnerOuter));
        assert_eq!(WallSequence::parse("bogus"), None);
        for (legacy, seq) in [
            ("inner wall/outer wall/infill", WallSequence::InnerOuter),
            ("infill/inner wall/outer wall", WallSequence::InnerOuter),
            ("outer wall/inner wall/infill", WallSequence::OuterInner),
            ("infill/outer wall/inner wall", WallSequence::OuterInner),
            ("inner-outer-inner wall/infill", WallSequence::InnerOuterInner),
        ] {
            assert_eq!(WallSequence::from_legacy_wall_infill_order(legacy), Some(seq), "{legacy}");
        }
    }

    #[test]
    fn wall_sequence_wins_over_the_legacy_key() {
        let mut raw = RawConfig::default();
        assert_eq!(WallSequence::from_raw(&raw), WallSequence::InnerOuter);
        raw.set_text("wall_infill_order", "outer wall/inner wall/infill");
        assert_eq!(WallSequence::from_raw(&raw), WallSequence::OuterInner);
        raw.set_text("wall_sequence", "inner-outer-inner wall");
        assert_eq!(WallSequence::from_raw(&raw), WallSequence::InnerOuterInner);
        raw.set_text("wall_sequence", "nonsense");
        assert_eq!(WallSequence::from_raw(&raw), WallSequence::InnerOuter);
    }
}
