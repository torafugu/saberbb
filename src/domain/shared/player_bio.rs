use chrono::{Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::domain::random_provider::RandomProvider;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlayerBio {
    pub birth_date: NaiveDate,
    pub height_cm: u16,
    pub weight_kg: u16,
    pub birthplace: String,
}

// Statistics Bureau population estimates, October 1, 2024 (thousands).
const PREFECTURES: [(&str, usize); 47] = [
    ("北海道", 5043),
    ("青森県", 1165),
    ("岩手県", 1145),
    ("宮城県", 2248),
    ("秋田県", 897),
    ("山形県", 1011),
    ("福島県", 1743),
    ("茨城県", 2806),
    ("栃木県", 1885),
    ("群馬県", 1890),
    ("埼玉県", 7332),
    ("千葉県", 6251),
    ("東京都", 14178),
    ("神奈川県", 9225),
    ("新潟県", 2099),
    ("富山県", 997),
    ("石川県", 1098),
    ("福井県", 739),
    ("山梨県", 791),
    ("長野県", 1987),
    ("岐阜県", 1916),
    ("静岡県", 3527),
    ("愛知県", 7460),
    ("三重県", 1711),
    ("滋賀県", 1402),
    ("京都府", 2520),
    ("大阪府", 8757),
    ("兵庫県", 5337),
    ("奈良県", 1285),
    ("和歌山県", 880),
    ("鳥取県", 531),
    ("島根県", 642),
    ("岡山県", 1831),
    ("広島県", 2714),
    ("山口県", 1281),
    ("徳島県", 685),
    ("香川県", 917),
    ("愛媛県", 1276),
    ("高知県", 656),
    ("福岡県", 5092),
    ("佐賀県", 788),
    ("長崎県", 1252),
    ("熊本県", 1697),
    ("大分県", 1085),
    ("宮崎県", 1033),
    ("鹿児島県", 1532),
    ("沖縄県", 1466),
];

impl PlayerBio {
    pub fn generate(age: u8, today: NaiveDate, rng: &mut dyn RandomProvider) -> Self {
        let months = u32::from(age) * 12;
        let latest = today.checked_sub_months(Months::new(months)).unwrap();
        let previous = today.checked_sub_months(Months::new(months + 12)).unwrap();
        let offset = rng.gen_range(0, (latest - previous).num_days() as usize - 1);
        let birth_date = latest - Days::new(offset as u64);
        // 2026 NPB roster means rounded to 181 cm and 87 kg. A shared height
        // component gives weight a moderate positive correlation with stature.
        let height = rng.normal_random(181.0, 5.5, 0.0, 1.0, 0.0);
        let weight = rng.normal_random(87.0 + 0.8 * (height - 181.0), 7.2, 0.0, 1.0, 0.0);
        let mut draw = rng.gen_range(1, PREFECTURES.iter().map(|p| p.1).sum());
        let birthplace = PREFECTURES
            .iter()
            .find(|(_, population)| {
                if draw <= *population {
                    true
                } else {
                    draw -= population;
                    false
                }
            })
            .expect("draw within total population")
            .0;
        Self {
            birth_date,
            height_cm: height.round().clamp(155.0, 216.0) as u16,
            weight_kg: weight.round().clamp(55.0, 140.0) as u16,
            birthplace: birthplace.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;
    use crate::domain::random_provider::RealRng;

    #[test]
    fn random_birthdays_preserve_age_across_leap_year_boundaries() {
        let mut rng = RealRng::from_seed(42);
        let mut leap_birthday = false;
        for (y, m, d) in [(2024, 2, 29), (2025, 2, 28), (2026, 3, 1), (2026, 1, 1)] {
            let today = NaiveDate::from_ymd_opt(y, m, d).unwrap();
            for age in 18..=40 {
                for _ in 0..100 {
                    let bio = PlayerBio::generate(age, today, &mut rng);
                    assert_eq!(today.years_since(bio.birth_date), Some(age.into()));
                    leap_birthday |= (bio.birth_date.month(), bio.birth_date.day()) == (2, 29);
                }
            }
        }
        assert!(leap_birthday);
    }
}
