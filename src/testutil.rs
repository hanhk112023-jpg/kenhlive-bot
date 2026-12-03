use crate::models::*;

pub fn sample_card() -> Card {
    Card {
        id: "test-st".to_string(),
        name: "Test".to_string(),
        season: "BDR".to_string(),
        position: "ST".to_string(),
        alt_positions: vec![],
        ovr: 123,
        shards: 60984,
        playstyles: vec![PlayStyle { name: "Sát Thủ Vòng Cấm".to_string(), level: 2 }],
        traits: vec!["Sút Xoáy".to_string()],
        skill_moves: 5,
        weak_foot: 5,
        stats: Stats { pace: 163, shooting: 161, passing: 154, dribbling: 163, defending: 90, physical: 143 },
        substats: SubStats { heading: 149, stamina: 85 },
        source_url: None,
        data_source: None,
    }
}
