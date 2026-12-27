//! Blood-lang equivalent of `refinements.blood.txt`:
//! Niche-optimized refined `Month` (1..=12) where `size_of::<Option<Month>>() == 1`
//! and `quarter(m: Month)` is exhaustive with zero fallback arm.

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Month {
    Jan = 1,
    Feb = 2,
    Mar = 3,
    Apr = 4,
    May = 5,
    Jun = 6,
    Jul = 7,
    Aug = 8,
    Sep = 9,
    Oct = 10,
    Nov = 11,
    Dec = 12,
}

impl Month {
    pub const fn check(n: u8) -> Option<Self> {
        match n {
            1 => Some(Self::Jan),
            2 => Some(Self::Feb),
            3 => Some(Self::Mar),
            4 => Some(Self::Apr),
            5 => Some(Self::May),
            6 => Some(Self::Jun),
            7 => Some(Self::Jul),
            8 => Some(Self::Aug),
            9 => Some(Self::Sep),
            10 => Some(Self::Oct),
            11 => Some(Self::Nov),
            12 => Some(Self::Dec),
            _ => None,
        }
    }
}

// Compile-time layout lock: Option<Month> uses enum niche and fits in 1 byte!
const _: () = {
    assert!(std::mem::size_of::<u8>() == 1);
    assert!(std::mem::size_of::<Month>() == 1);
    assert!(std::mem::size_of::<Option<Month>>() == 1);
    assert!(std::mem::size_of::<Option<u8>>() == 2);
};

pub const fn quarter(m: Month) -> &'static str {
    match m {
        Month::Jan | Month::Feb | Month::Mar => "Q1",
        Month::Apr | Month::May | Month::Jun => "Q2",
        Month::Jul | Month::Aug | Month::Sep => "Q3",
        Month::Oct | Month::Nov | Month::Dec => "Q4",
    }
}

pub const fn quarter_of(n: u8) -> Option<&'static str> {
    match Month::check(n) {
        Some(m) => Some(quarter(m)),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_map_to_quarters_without_fallback_arm() {
        for n in 1..=3 {
            assert_eq!(quarter(Month::check(n).unwrap()), "Q1");
        }
        for n in 4..=6 {
            assert_eq!(quarter(Month::check(n).unwrap()), "Q2");
        }
        for n in 7..=9 {
            assert_eq!(quarter(Month::check(n).unwrap()), "Q3");
        }
        for n in 10..=12 {
            assert_eq!(quarter(Month::check(n).unwrap()), "Q4");
        }
    }

    #[test]
    fn guard_narrows_u8_at_boundary() {
        assert_eq!(quarter_of(0), None);
        assert_eq!(quarter_of(1), Some("Q1"));
        assert_eq!(quarter_of(6), Some("Q2"));
        assert_eq!(quarter_of(12), Some("Q4"));
        assert_eq!(quarter_of(13), None);
        assert_eq!(quarter_of(255), None);
    }

    #[test]
    fn option_month_fits_in_one_byte() {
        assert_eq!(std::mem::size_of::<u8>(), 1);
        assert_eq!(std::mem::size_of::<Month>(), 1);
        assert_eq!(std::mem::size_of::<Option<Month>>(), 1);
        assert_eq!(std::mem::size_of::<Option<u8>>(), 2);
        assert!(Month::check(0).is_none());
        assert!(Month::check(1).is_some());
        assert!(Month::check(12).is_some());
        assert!(Month::check(13).is_none());
        assert!(Month::check(255).is_none());
    }
}
