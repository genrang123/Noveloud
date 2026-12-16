//! Setup and its TTS child share this embedded catalog. No system locale lookup.
use std::{collections::BTreeMap, sync::LazyLock};

pub const CODES: [&str; 14] = [
    "en", "vi", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
];

// Slint's default Han fallback can choose a Japanese font without simplified glyphs.
pub fn font(code: &str) -> &'static str {
    match code {
        "zh" => "Microsoft YaHei UI",
        "ja" => "Yu Gothic UI",
        "ko" => "Malgun Gothic",
        "hi" => "Nirmala UI",
        "th" => "Leelawadee UI",
        _ => "Nunito",
    }
}

type Catalog = BTreeMap<String, BTreeMap<String, String>>;
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../ui/setup-locales.json")).expect("embedded setup catalog")
});

pub fn text(code: &str, key: &str) -> &'static str {
    CATALOG
        .get(code)
        .and_then(|row| row.get(key))
        .or_else(|| CATALOG["en"].get(key))
        .map_or("", String::as_str)
}

// Order also defines the installer's bit mask. RAM and free disk are rounded
// planning recommendations for one CPU model, not enforced minimums.
pub struct ModelGuide {
    pub id: &'static str,
    pub title: &'static str,
    pub mb: i32,
    pub languages: &'static [&'static str],
    ram: &'static str,
    source_audio: &'static str,
    disk: u8,
}

pub const MODELS: [ModelGuide; 5] = [
    ModelGuide {
        id: "vieneu",
        title: "VieNeu v3 Turbo",
        mb: 786,
        languages: &["vi"],
        ram: "4–8 GB",
        source_audio: "48 kHz",
        disk: 4,
    },
    ModelGuide {
        id: "kokoro",
        title: "Kokoro",
        mb: 383,
        languages: &["en-US", "en-GB", "zh"],
        ram: "2–4 GB",
        source_audio: "82M · 24 kHz",
        disk: 2,
    },
    ModelGuide {
        id: "omnivoice",
        title: "OmniVoice",
        mb: 3710,
        languages: &CODES,
        ram: "8–16 GB",
        source_audio: "800M · 24 kHz",
        disk: 12,
    },
    ModelGuide {
        id: "espeak",
        title: "eSpeak NG",
        mb: 16,
        languages: &[
            "en-US", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
        ],
        ram: "512 MB–1 GB",
        source_audio: "22.05 kHz",
        disk: 1,
    },
    ModelGuide {
        id: "supertonic",
        title: "Supertonic 3",
        mb: 439,
        languages: &["en"],
        ram: "2–4 GB",
        source_audio: "99M · 44.1 kHz",
        disk: 2,
    },
];

impl ModelGuide {
    pub fn language_caption(&self, lang: &str) -> String {
        let mut codes = Vec::new();
        for tag in self.languages {
            let base = tag.split('-').next().unwrap_or(tag);
            if !codes.contains(&base) {
                codes.push(base);
            }
        }
        if codes.len() < 4 {
            return codes
                .iter()
                .map(|code| text(lang, &format!("tts_{code}")))
                .collect::<Vec<_>>()
                .join(" · ");
        }
        format!(
            "{} · +{}",
            codes[..4].join(" · ").to_ascii_uppercase(),
            codes.len() - 4
        )
    }

    pub fn download(&self, lang: &str) -> String {
        size(self.mb, lang)
    }

    /// Short hover copy and the complete scrollable description for the info button.
    pub fn help(&self, lang: &str) -> (String, String) {
        let t = |key: &str| text(lang, key);
        let names = self
            .languages
            .iter()
            .map(|tag| {
                let (base, region) = tag.split_once('-').unwrap_or((tag, ""));
                let name = t(&format!("tts_{base}"));
                if region.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name} ({region})")
                }
            })
            .collect::<Vec<_>>()
            .join(if matches!(lang, "zh" | "ja") {
                "、"
            } else {
                ", "
            });
        let (usage, limit) = match self.id {
            "vieneu" => ("use_medium", "presets_only"),
            "omnivoice" => ("use_high", ""),
            "espeak" => ("use_minimal", "no_vi"),
            _ => ("use_low", "no_vi"),
        };
        let mut original = t(&format!("base_{}", self.id)).to_owned();
        match self.id {
            "kokoro" => {
                let all = ["en", "zh", "ja", "fr", "es", "hi", "it", "pt"]
                    .map(|tag| t(&format!("tts_{tag}")))
                    .join(", ");
                original.push_str(&format!("\n{all}"));
            }
            "espeak" => original.push_str(&format!("\n{}", t("vi_accents"))),
            _ => (),
        }
        let restriction = if limit.is_empty() {
            String::new()
        } else {
            format!("\n{}", t(limit))
        };
        let device = match self.id {
            "vieneu" => format!("ONNX · {} 2–4 GB VRAM", t("optional_gpu")),
            "omnivoice" => format!("{} · {} 6–8 GB+ VRAM", t("slow_cpu"), t("advised_gpu")),
            "supertonic" => format!("ONNX · {}", t("no_gpu")),
            "kokoro" => t("optional_gpu").to_owned(),
            _ => t("no_gpu").to_owned(),
        };
        let preview = format!(
            "{}\n{} · {names}{restriction}\n\n{} · {} RAM · {} GB {}\nWindows x64 · {}\n{device}",
            t(self.id),
            t("languages"),
            t("recommended"),
            self.ram,
            self.disk,
            t("disk"),
            t("internet"),
        );
        let detail = format!(
            "{preview}\n{}\n\n{} · {}\n{original}",
            t(usage),
            t("original"),
            self.source_audio
        );
        (preview, detail)
    }
}

pub fn size(mb: i32, lang: &str) -> String {
    if mb < 1000 {
        return format!("{mb} MB");
    }
    let decimal = if matches!(lang, "en" | "zh" | "ja" | "ko" | "hi" | "th") {
        '.'
    } else {
        ','
    };
    let mut digits = format!("{:03}", mb % 1000);
    if digits.ends_with('0') {
        digits.pop();
    }
    format!("{}{decimal}{digits} GB", mb / 1000)
}

#[test]
fn complete_translations() {
    assert_eq!(CATALOG.len(), CODES.len());
    for code in CODES {
        let row = &CATALOG[code];
        assert!(row.keys().eq(CATALOG["en"].keys()), "{code}");
        assert!(row.values().all(|value| !value.trim().is_empty()), "{code}");
        assert!(row["license"].contains("Open RAIL-M"));
        for model in &MODELS {
            let (preview, detail) = model.help(code);
            assert!(detail.starts_with(&preview) && !preview.contains(&row["original"]));
            assert!(detail.contains(&row[model.id]) && detail.contains(&row["recommended"]));
            assert!(detail.contains(model.ram) && detail.contains(&row["disk"]));
            assert!(
                detail.contains(model.source_audio)
                    && detail.contains(&row[&format!("base_{}", model.id)])
            );
            assert_eq!(
                detail.contains(&row["no_vi"]),
                !model.languages.contains(&"vi")
            );
            assert_eq!(detail.contains(&row["vi_accents"]), model.id == "espeak");
            assert_eq!(detail.contains(&row["presets_only"]), model.id == "vieneu");
            assert_eq!(
                detail.contains("VRAM"),
                matches!(model.id, "vieneu" | "omnivoice")
            );
            for tag in model.languages {
                let base = tag.split('-').next().unwrap();
                assert!(detail.contains(&row[&format!("tts_{base}")]));
            }
        }
    }
}
