//! Zero-dependency multi-language UI localization (`En`, `Ru`, `Ja`, `Zh`, `Ko`)
//! with extensible [`UiStrings`] trait for app-specific overrides.

/// Built-in supported UI languages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Lang {
    #[default]
    En,
    Ru,
    Ja,
    Zh,
    Ko,
}

impl Lang {
    /// All supported languages in canonical UI selector order.
    pub const ALL: [Self; 5] = [Self::En, Self::Ru, Self::Ja, Self::Zh, Self::Ko];

    /// ISO-639-1 lowercase language code (`"en"`, `"ru"`, `"ja"`, `"zh"`, `"ko"`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
            Self::Ja => "ja",
            Self::Zh => "zh",
            Self::Ko => "ko",
        }
    }

    /// Parses a locale/language tag (`"ru-RU"`, `"ja"`, `"zh-CN"`, `"ko"`, etc.), defaulting to [`Lang::En`].
    pub fn parse(raw: &str) -> Self {
        let s = raw.trim().to_ascii_lowercase();
        if s.starts_with("ru") {
            Self::Ru
        } else if s.starts_with("ja") || s.starts_with("jp") {
            Self::Ja
        } else if s.starts_with("zh") || s.starts_with("cn") {
            Self::Zh
        } else if s.starts_with("ko") || s.starts_with("kr") {
            Self::Ko
        } else {
            Self::En
        }
    }

    /// Native display name of the language.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ru => "Русский",
            Self::Ja => "日本語",
            Self::Zh => "中文",
            Self::Ko => "한국어",
        }
    }
}

/// String resolver trait used by Appearance Studio, modal chrome, and reusable widgets.
///
/// Implement this trait to plug an application's custom localization table into `liquid-glass-win`,
/// or pass [`Lang`] directly to use the built-in 5-language table.
pub trait UiStrings {
    /// Translates an English library UI key into the active language.
    fn tr(&self, key: &'static str) -> &'static str;

    /// Optional custom label for extended color slot 7 (defaults to `"Secondary"`, e.g. `"Family"` in Quota Watch).
    fn secondary_slot_label(&self) -> &'static str {
        self.tr("Secondary")
    }
}

impl UiStrings for Lang {
    fn tr(&self, key: &'static str) -> &'static str {
        tr(*self, key)
    }
}

/// Translates a built-in English library UI key into `lang`.
pub fn tr(lang: Lang, key: &'static str) -> &'static str {
    let idx = match lang {
        Lang::En => return key,
        Lang::Ru => 0,
        Lang::Ja => 1,
        Lang::Zh => 2,
        Lang::Ko => 3,
    };
    let row: [&'static str; 4] = match key {
        // Common shell & modal buttons
        "Options" => ["Опции", "オプション", "选项", "옵션"],
        "Appearance" => ["Оформление", "外観", "外观", "외관"],
        "Done" => ["Готово", "完了", "完成", "완료"],
        "Cancel" => ["Отмена", "キャンセル", "取消", "취소"],
        "Close" => ["Закрыть", "閉じる", "关闭", "닫기"],
        "Minimize" => ["Свернуть", "最小化", "最小化", "최소화"],
        "Quit" => ["Выход", "終了", "退出", "종료"],
        "Undo" => ["Отмена", "元に戻す", "撤销", "되돌리기"],
        "Back" => ["Назад", "戻る", "返回", "뒤로"],
        "Auto" => ["Авто", "自動", "自动", "자동"],
        "Confirm?" => ["Точно?", "確認？", "确认？", "확인?"],

        // Theme preset names
        "THEME PRESET" => ["ТЕМА", "テーマ", "主题预设", "테마 프리셋"],
        "Themes" => ["Темы", "テーマ", "主题预设", "테마"],
        "Dark" => ["Тёмная", "ダーク", "深色", "다크"],
        "Light" => ["Светлая", "ライト", "浅色", "라이트"],
        "Violet" => ["Фиолет", "バイオレット", "紫罗兰", "바이올렛"],
        "Rose" => ["Роза", "ローズ", "玫瑰", "로즈"],
        "Ocean" => ["Океан", "オーシャン", "海洋", "오션"],
        "Forest" => ["Лес", "フォレスト", "森林", "포레스트"],
        "Custom" => ["Своя", "カスタム", "自定义", "사용자 지정"],
        "Custom colors" => ["Свои цвета", "カスタムカラー", "自定义颜色", "사용자 색상"],
        "Copy preset" => [
            "Взять из темы",
            "テーマを複製",
            "复制当前主题",
            "프리셋 복사",
        ],
        "ELEMENT COLORS" => ["ЦВЕТА ЭЛЕМЕНТОВ", "要素カラー", "元素颜色", "요소 색상"],

        // 8 color slots
        "BG" | "Background" => ["Фон", "背景", "背景", "배경"],
        "Panel" => ["Панель", "パネル", "面板", "패널"],
        "Text" => ["Текст", "文字", "文字", "텍스트"],
        "Accent" => ["Акцент", "強調色", "强调色", "강조색"],
        "Sidebar" => ["Меню", "サイドバー", "侧边栏", "사이드바"],
        "Controls" => ["Кнопки", "コントロール", "控件", "컨트롤"],
        "Borders" => ["Рамки", "枠線", "边框", "테두리"],
        "Secondary" => ["Второй", "補助色", "辅助色", "보조색"],
        "Family" => ["Семья", "ファミリー", "家庭", "패밀리"],

        // Accent Hue Shift
        "Accent hue" => ["Оттенок акцента", "アクセント色相", "强调色调", "강조 색조"],
        "Reset hue" => ["Сброс", "リセット", "重置", "초기화"],

        // Optical profiles & sliders
        "APPLE LIQUID GLASS OPTICS" => [
            "ОПТИКА LIQUID GLASS",
            "LIQUID GLASS 光学設定",
            "LIQUID GLASS 光学效果",
            "LIQUID GLASS 광학 설정",
        ],
        "Clear" => ["Чистое", "クリア", "通透", "클리어"],
        "Frost" => ["Матовое", "フロスト", "磨砂", "프로스트"],
        "Prism" => ["Призма", "プリズム", "棱镜", "프리즘"],
        "Subtle" => ["Мягкое", "ソフト", "柔和", "은은함"],
        "Background opacity" => [
            "Плотность фона",
            "背景の不透明度",
            "背景不透明度",
            "배경 불투명도",
        ],
        "Background blur" => ["Размытие фона", "背景のぼかし", "背景模糊", "배경 흐림"],
        "Refraction" => ["Преломление", "屈折", "折射", "굴절"],
        "Dispersion (RGB prism)" => [
            "Дисперсия (RGB)",
            "色分散 (RGB)",
            "色散 (RGB 棱镜)",
            "분산 (RGB 프리즘)",
        ],
        "Glass depth & rim" => [
            "Глубина и блик",
            "厚みとリム光",
            "厚度与高光边",
            "두께 및 림 광택",
        ],

        // Toggles & scale
        "Live desktop refraction (GPU)" => [
            "Живое преломление рабочего стола (GPU)",
            "ライブ背景屈折 (GPU)",
            "实时桌面折射 (GPU)",
            "실시간 바탕화면 굴절 (GPU)",
        ],
        "Reduce transparency" => [
            "Без прозрачности",
            "透明度を下げる",
            "降低透明度",
            "투명도 줄이기",
        ],
        "Reduce motion" => [
            "Меньше анимации",
            "視差効果を減らす",
            "减弱动态效果",
            "동작 줄이기",
        ],
        "Reduce motion · Windows" => [
            "Меньше анимации · Windows",
            "視差効果を減らす · Windows",
            "减弱动态效果 · Windows",
            "동작 줄이기 · Windows",
        ],
        "UI SCALE (CTRL + WHEEL)" => [
            "МАСШТАБ (CTRL + КОЛЕСО)",
            "UI スケール (CTRL+ホイール)",
            "界面缩放 (CTRL + 滚轮)",
            "UI 배율 (CTRL + 휠)",
        ],
        "Reset appearance" => ["Сбросить вид", "外観をリセット", "重置外观", "외관 초기화"],

        // Dynamic context captions
        "Apple Liquid Glass refraction, Cauchy RGB prism dispersion, blur, and visual palette studio" => {
            [
                "Преломление Liquid Glass, RGB-дисперсия Коши, размытие и палитра",
                "Liquid Glass の屈折・RGB 色分散・ぼかし・カラーパレット設定",
                "Liquid Glass 折射、柯西 RGB 色散、模糊与视觉调色板",
                "Liquid Glass 굴절, Cauchy RGB 분산, 흐림 및 색상 팔레트 스튜디오",
            ]
        }
        "Live desktop lens refraction + curved squircle glass & RGB prism on every control." => [
            "Живое преломление рабочего стола, скруглённые линзы и RGB-призма на каждом элементе.",
            "すべてのコントロールでライブ背景屈折と RGB プリズムを描画します。",
            "每个控件均具备实时桌面折射、连续曲率玻璃与 RGB 棱镜色散。",
            "모든 컨트롤에 실시간 바탕화면 굴절과 스퀘어클 RGB 프리즘을 적용합니다.",
        ],
        "Paused by Windows Transparency" => [
            "Отключено в настройках прозрачности Windows",
            "Windows の透明効果設定により一時停止中",
            "已被 Windows 透明效果设置暂停",
            "Windows 투명 효과 설정으로 일시 중지됨",
        ],
        "Windows high contrast. Effects are paused." => [
            "Включена высокая контрастность Windows. Эффекты на паузе.",
            "Windows ハイコントラスト有効。効果は停止中です。",
            "已启用 Windows 高对比度，效果已暂停。",
            "Windows 고대비 모드입니다. 효과가 일시 중지되었습니다.",
        ],
        "Transparency is turned off in Windows." => [
            "Прозрачность отключена в настройках Windows.",
            "Windows で透明効果がオフになっています。",
            "Windows 中已关闭透明效果。",
            "Windows에서 투명 효과가 꺼져 있습니다.",
        ],
        "Turn off Reduce transparency to adjust blur." => [
            "Выключите «Без прозрачности», чтобы настроить оптику.",
            "光学設定を調整するには「透明度を下げる」をオフにしてください。",
            "关闭“降低透明度”以调整玻璃光学效果。",
            "광학 효과를 조절하려면 투명도 줄이기를 끄세요.",
        ],
        "Lower opacity to see blur behind the window." => [
            "Уменьшите плотность фона, чтобы увидеть размытие и преломление.",
            "不透明度を下げると背後のぼかしと屈折が見えます。",
            "降低背景不透明度以显示窗口后的模糊与折射。",
            "불투명도를 낮추면 창 뒤의 흐림과 굴절이 보입니다.",
        ],
        _ => return key,
    };
    row[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_languages_parse_and_translate_core_appearance_keys() {
        assert_eq!(Lang::parse("ru-RU"), Lang::Ru);
        assert_eq!(Lang::parse("ja-JP"), Lang::Ja);
        assert_eq!(Lang::parse("zh-CN"), Lang::Zh);
        assert_eq!(Lang::parse("ko-KR"), Lang::Ko);
        assert_eq!(Lang::parse("unknown"), Lang::En);

        for lang in Lang::ALL {
            for key in [
                "Appearance",
                "Dark",
                "Light",
                "Clear",
                "Frost",
                "Prism",
                "Subtle",
                "Refraction",
                "Dispersion (RGB prism)",
                "Background opacity",
                "Background blur",
                "Reduce transparency",
                "Reduce motion",
                "Done",
                "Reset appearance",
            ] {
                let s = lang.tr(key);
                assert!(!s.is_empty(), "empty translation for {lang:?} / {key}");
                if lang != Lang::En {
                    assert_ne!(s, key, "untranslated key for {lang:?} / {key}");
                }
            }
        }
    }
}
