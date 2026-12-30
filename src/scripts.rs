use pulse_ui::egui::{
    Context, FontData, FontFamily, Id,
    epaint::text::{FontInsert, FontPriority, InsertFontFamily},
};
use std::{fs, path::PathBuf, thread};

const FONTS: &[&[&str]] = &[
    &["msyh.ttc", "msjh.ttc", "simsun.ttc", "YuGothR.ttc"],
    &["YuGothR.ttc", "meiryo.ttc", "msgothic.ttc"],
    &["malgun.ttf", "gulim.ttc"],
    &["Nirmala.ttf", "mangal.ttf"],
    &["LeelawUI.ttf", "tahoma.ttf"],
    &["mmrtext.ttf"],
];

pub fn observe(ctx: &Context, text: &str) {
    if text.is_ascii() {
        return;
    }
    let mut required: u8 = 0;
    for ch in text.chars() {
        required |= match ch as u32 {
            0x3400..=0x9fff | 0xf900..=0xfaff => 1,
            0x3040..=0x30ff | 0x31f0..=0x31ff => 2,
            0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => 4,
            0x900..=0xdff => 8,
            0xe00..=0xeff | 0x1780..=0x17ff => 16,
            0x1000..=0x109f => 32,
            _ => 0,
        };
    }
    if required == 0 {
        return;
    }
    let missing = ctx.data_mut(|data| {
        let known = data.get_temp_mut_or_default::<u8>(Id::new("fallback-script-fonts"));
        let missing = required & !*known;
        *known |= missing;
        missing
    });
    if missing == 0 {
        return;
    }
    let ctx = ctx.clone();
    let _ = thread::Builder::new()
        .name("Script fonts".into())
        .spawn(move || {
            let Some(windows) = std::env::var_os("WINDIR") else {
                return;
            };
            let folder = PathBuf::from(windows).join("Fonts");
            for (i, candidates) in FONTS.iter().enumerate() {
                if missing & (1 << i) == 0 {
                    continue;
                }
                for &file in *candidates {
                    if let Ok(font) = fs::read(folder.join(file)) {
                        let families = [
                            FontFamily::Proportional,
                            FontFamily::Name("Semibold".into()),
                        ]
                        .map(|family| InsertFontFamily {
                            family,
                            priority: FontPriority::Lowest,
                        });
                        ctx.add_font(FontInsert::new(
                            file,
                            FontData::from_owned(font),
                            families.into(),
                        ));
                        ctx.request_repaint();
                        break;
                    }
                }
            }
        });
}
