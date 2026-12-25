//! 規格的選項與單位的中文。

/// 選項的說明（小寫比對）。
const VALUES: &[(&str, &str)] = &[
    ("auto", "自動"),
    ("cool", "冷氣"),
    ("heat", "暖氣"),
    ("dry", "除濕"),
    ("fan", "送風"),
    ("sleep", "睡眠"),
    ("favorite", "最愛"),
    ("manual", "手動"),
    ("none", "無"),
    ("low", "低"),
    ("medium", "中"),
    ("middle", "中"),
    ("high", "高"),
    ("idle", "閒置"),
    ("normal", "標準"),
    ("silent", "靜音"),
    ("quiet", "安靜"),
    ("turbo", "強力"),
    ("strong", "強力"),
    ("day", "日光"),
    ("night", "夜燈"),
    ("natural wind", "自然風"),
    ("straight wind", "直吹風"),
];

/// 選項的中文；查不到時保留原文（已截短）。
pub fn option(description: &str) -> String {
    let text = description.trim();
    let lower = text.to_ascii_lowercase();
    if let Some((_, zh)) = VALUES.iter().find(|(en, _)| *en == lower) {
        return (*zh).to_string();
    }
    if let Some(n) = lower
        .strip_prefix("level")
        .and_then(|n| n.trim().parse::<u32>().ok())
    {
        return format!("{n} 檔");
    }
    crate::state::clean_text(text, 12)
}

/// 單位的寫法。
pub fn unit(name: &str, unit: Option<&str>) -> &'static str {
    match unit {
        Some("percentage") => "%",
        Some("celsius") => "°C",
        Some("kelvin") => "K",
        Some("watt") => "W",
        _ if name.starts_with("pm2.5") => "µg/m³",
        _ => "",
    }
}
