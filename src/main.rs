#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod discord;
mod dj;
mod net;
mod oauth;
mod player;
mod shell;
mod update;
mod visualizer;

use egui::{
    Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, Vec2,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------- палитра ----------
// Основной цвет интерфейса и производные от него поверхности хранятся в
// атомиках: тема применяется сразу, без перезапуска.
const MAIN_DEFAULT_HEX: &str = "#101216";
/// На витринах («Винил», «Постер», «Волны») фон всегда тёмный — текст там светлый.
const STAGE_TXT: Color32 = Color32::from_rgb(0xee, 0xf1, 0xf5);
const STAGE_MUT: Color32 = Color32::from_rgb(0x93, 0x9d, 0xab);
static MAIN_RGB: AtomicU32 = AtomicU32::new(0x101216);
/// Цвет акцента из настроек (по умолчанию — фирменный зелёный Spotify).
const ACCENT_DEFAULT_HEX: &str = "#1db954";
static ACCENT_RGB: AtomicU32 = AtomicU32::new(0x1db954);

fn rgb_from_atomic(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn rgb_to_hsl(c: Color32) -> (f32, f32, f32) {
    let r = c.r() as f32 / 255.0;
    let g = c.g() as f32 / 255.0;
    let b = c.b() as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h.rem_euclid(360.0), s.min(1.0), l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> Color32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let f = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

/// Воспринимаемая яркость цвета: 0 — чёрный, 1 — белый.
fn color_lum(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

fn main_base() -> Color32 {
    rgb_from_atomic(MAIN_RGB.load(Ordering::Relaxed))
}

/// Светлый ли основной фон (тогда текст и полупрозрачные слои тёмные).
fn main_is_light() -> bool {
    color_lum(main_base()) > 0.46
}

/// Ступень палитры: сдвиг светлоты и множитель насыщенности от основного цвета.
fn theme_shade(dl: f32, sat_mul: f32) -> Color32 {
    let (h, s, l) = rgb_to_hsl(main_base());
    hsl_to_rgb(h, s * sat_mul, l + dl)
}

fn bg() -> Color32 {
    main_base()
}
fn sidebar() -> Color32 {
    theme_shade(-0.020, 1.35)
}
fn menu_panel() -> Color32 {
    theme_shade(0.017, 1.10)
}
fn card() -> Color32 {
    theme_shade(0.037, 1.15)
}
fn card_hover() -> Color32 {
    theme_shade(0.089, 1.15)
}
fn row_hover() -> Color32 {
    theme_shade(0.026, 1.15)
}
fn extreme() -> Color32 {
    theme_shade(0.057, 1.15)
}
fn stroke_col() -> Color32 {
    theme_shade(0.098, 1.05)
}
fn txt() -> Color32 {
    if main_is_light() {
        Color32::from_rgb(0x12, 0x15, 0x1a)
    } else {
        Color32::from_rgb(0xee, 0xf1, 0xf5)
    }
}
fn muted() -> Color32 {
    if main_is_light() {
        // На светлой теме — приглушение основного текста к фону, а не
        // фиксированный серый: на средне-серых пользовательских цветах он
        // оказывался бы слишком бледным.
        mix_color(txt(), bg(), 0.34)
    } else {
        Color32::from_rgb(0x93, 0x9d, 0xab)
    }
}
fn faint() -> Color32 {
    mix_color(muted(), bg(), 0.45)
}

/// Цвет ошибок: на светлой теме темнее, чтобы оставаться читаемым.
fn danger_col() -> Color32 {
    if main_is_light() {
        Color32::from_rgb(0xb3, 0x26, 0x1e)
    } else {
        Color32::from_rgb(0xff, 0x6e, 0x6e)
    }
}

/// Цвет предупреждений (например, нераспознанный HEX-код в настройках).
fn warn_col() -> Color32 {
    if main_is_light() {
        Color32::from_rgb(0xa8, 0x4b, 0x00)
    } else {
        Color32::from_rgb(0xe6, 0x8a, 0x6a)
    }
}
/// Полупрозрачный нейтральный слой: светлый на тёмной теме, тёмный на светлой.
fn overlay_alpha(a: u8) -> Color32 {
    if main_is_light() {
        Color32::from_rgba_unmultiplied(0, 0, 0, a)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, a)
    }
}
fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn accent() -> Color32 {
    rgb_from_atomic(ACCENT_RGB.load(Ordering::Relaxed))
}

fn accent_alpha(a: u8) -> Color32 {
    with_alpha(accent(), a)
}

/// Акцент чуть светлее — для подсветки при наведении.
fn accent_light() -> Color32 {
    mix_color(accent(), Color32::from_rgb(255, 255, 255), 0.16)
}

/// Акцент чуть темнее — для неактивных элементов (например, сыгранной части).
fn accent_dim() -> Color32 {
    mix_color(accent(), bg(), 0.24)
}

/// Цвет текста и значков поверх акцентной заливки.
fn on_accent() -> Color32 {
    if color_lum(accent()) > 0.34 {
        Color32::from_rgb(0x0a, 0x0c, 0x0f)
    } else {
        Color32::from_rgb(0xf4, 0xf6, 0xf9)
    }
}

fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let t = s.trim().trim_start_matches('#');
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let b = t.as_bytes();
    if b.len() == 6 {
        Some([
            hex(b[0])? * 16 + hex(b[1])?,
            hex(b[2])? * 16 + hex(b[3])?,
            hex(b[4])? * 16 + hex(b[5])?,
        ])
    } else if b.len() == 3 {
        Some([hex(b[0])? * 17, hex(b[1])? * 17, hex(b[2])? * 17])
    } else {
        None
    }
}

/// Применить цвет акцента из HEX-строки. Возвращает `false`, если строка не цвет.
fn set_accent(hex: &str) -> bool {
    let Some([r, g, b]) = parse_hex_color(hex) else {
        return false;
    };
    ACCENT_RGB.store(
        ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        Ordering::Relaxed,
    );
    true
}

/// Применить основной цвет из HEX-строки. Возвращает `false`, если строка не цвет.
fn set_main(hex: &str) -> bool {
    let Some([r, g, b]) = parse_hex_color(hex) else {
        return false;
    };
    MAIN_RGB.store(
        ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        Ordering::Relaxed,
    );
    true
}

fn color_hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// Размер мини-плеера (отдельное окно поверх всех).
const MINI_W: f32 = 424.0;
const MINI_H: f32 = 120.0;
/// До каких пор мини-плеер можно сжать и растянуть.
const MINI_MIN_W: f32 = 244.0;
const MINI_MAX_W: f32 = 720.0;
const MINI_MIN_H: f32 = 78.0;
const MINI_MAX_H: f32 = 220.0;

/// История изменений для вкладки «Что нового».
const CHANGELOG: &[(&str, &str, &[&str])] = &[
    (
        "1.0.6",
        "сейчас",
        &[
            "Корейский язык: добавлен запасной шрифт Malgun Gothic — корейские названия треков, имена исполнителей и текст песен теперь отображаются нормально, а не квадратиками.",
        ],
    ),
    (
        "1.0.5",
        "ранее",
        &[
            "«Что нового»: длинные строки теперь переносятся по ширине окна — история версий читается целиком, ничего не обрезается.",
        ],
    ),
    (
        "1.0.4",
        "ранее",
        &[
            "Предзагрузка следующего трека: пока играет текущий трек, плеер заранее узнаёт, что будет дальше, и загружает обложку следующего трека в кэш.",
            "Мгновенное переключение в конце трека: следующий трек с уже готовой обложкой появляется в интерфейсе сразу, без задержки и мигания. Момент окончания считается по настоящей длительности воспроизведения Soloist, а когда Spotify подтверждает переход, подтягиваются история прослушивания и очередь. В режиме Spotify DJ трек по-прежнему переключает сам DJ.",
        ],
    ),
    (
        "1.0.3",
        "ранее",
        &[
            "Чат с DJ: зажмите кнопку DJ (в нижней панели или мини-плеере) — поверх окна откроется чат. Напишите или скажите голосом, что нужно: «включи Кино», «поставь что-нибудь весёлое», «добавь в очередь Мельницу», «пауза», «продолжи», «следующий», «предыдущий», «громче», «тише», «громкость 40», «перемешай», «умное перемешивание», «включи похожее», «мне нравится», «что играет», «включи диджея» и другое — полный список по слову «помощь». Короткий клик по DJ, как и раньше, включает Spotify DJ.",
            "Голосовой ввод в чате: нажмите микрофон и говорите — запись с микрофона (WASAPI) и локальное распознавание речи (whisper.cpp) работают без интернет-сервисов. В первый раз плеер сам скачает распознаватель и модель (~68 МБ) в %LOCALAPPDATA%\\MoyPleer\\speech, распознанная фраза сразу отправляется DJ.",
        ],
    ),
    (
        "1.0.2",
        "ранее",
        &[
            "В Discord Rich Presence теперь передаётся обложка трека: она показывается большой картинкой рядом с названием и исполнителем, а при наведении — название альбома. Discord сам проксирует изображение из Spotify.",
        ],
    ),
    (
        "1.0.1",
        "ранее",
        &[
            "Исправлено отображение активности в Discord: статус «слушает spotylite» отправлялся раньше, чем Discord завершал подключение, и терялся. Теперь плеер дожидается готовности Discord и показывает трек с таймером, а после перезапуска Discord сам переподключается и возвращает статус.",
        ],
    ),
    (
        "1.0.0",
        "ранее",
        &[
            "Первая стабильная версия spotylite: поиск и очередь с перетаскиванием, удаление треков из очереди и плейлистов, текст песен, мини-плеер, витрины «Винил», «Постер» и «Волны», настройка основного цвета и акцента, Discord Rich Presence и автообновление.",
            "Чистка кода: убраны неиспользуемые функции и запросы, сборка проходит без предупреждений компилятора.",
        ],
    ),
    (
        "0.1.18",
        "ранее",
        &[
            "В правой панели «Очередь» появились поиск по названию, исполнителю и альбому, кнопка «Очистить» и пункты «Убрать из очереди» и «Очистить очередь» в меню по правому клику. Убранные треки пропускаются, а после очистки воспроизведение останавливается, когда доиграет текущий трек (Spotify сам удалять из очереди не умеет).",
            "В открытом плейлисте в меню по правому клику на треке появился пункт «Убрать из плейлиста»; сам этот плейлист больше не предлагается в «Добавить в плейлист».",
        ],
    ),
    (
        "0.1.17",
        "ранее",
        &[
            "В настройках, в категории «Оформление», появился блок «Основной цвет»: от выбранного оттенка зависят фон окна, панели, карточки, поля, рамки и цвет текста. Доступны восемь готовых тёмных тем, палитра и HEX-код — цвет применяется сразу, без перезапуска, и сохраняется в настройках.",
            "Для светлых основных цветов интерфейс переключается на тёмный текст, а подсказки, ошибки и предупреждения подбирают контрастный оттенок; витрины «Винил», «Постер» и «Волны» остаются с тёмным фоном и светлым текстом.",
            "Надписи на акцентных кнопках, выделенный текст и переключатели теперь подстраиваются под яркость акцента: на светлых акцентах текст становится тёмным.",
        ],
    ),
    (
        "0.1.16",
        "ранее",
        &[
            "Очередь в правой панели теперь можно перетаскивать: тяни строку вверх или вниз, и порядок треков меняется на ходу. Перестановка сохраняется, пока играет текущий список.",
            "В меню трека по правому клику появился пункт «Играть следующим» — трек встаёт в начало очереди и запускается сразу после текущего. «Добавить в очередь» по-прежнему ставит трек в конец.",
            "Discord Rich Presence: в настройках, в категории «Система», включается показ статуса «слушает spotylite — трек, исполнитель» с полосой времени. Нужен Application ID из Discord Developer Portal и запущенный Discord.",
            "Новая категория настроек «Оформление»: цвет акцента выбирается из восьми готовых цветов, палитрой или HEX-кодом и применяется сразу — кнопки, полосы перемотки, активные вкладки и переключатели перекрашиваются на лету.",
            "В мини-плеере появилась полоса перемотки с текущим и общим временем; она показывается, когда окно достаточно высокое, и прячется в самом компактном виде.",
            "Переключение между витринами «Винил», «Постер» и «Волны» стало плавным: новый экран мягко проявляется за треть секунды.",
        ],
    ),
    (
        "0.1.15",
        "ранее",
        &[
            "В настройках, в категории «Витрины и панели», появились отдельные переключатели «Скрывать левую панель на витринах» и «Скрывать верхнюю панель на витринах»: на «Виниле», «Постере» и «Волнах» панели прячутся за край окна и плавно выезжают, когда курсор подходит к левому или верхнему краю (верхняя — вместе с тремя кружками окна).",
            "Фотография исполнителя на «Постере» теперь того же размера, что и обложка, и оформлена такой же наклонённой карточкой-«полароидом»; при необходимости обложка и фото вместе подстраиваются под ширину окна.",
        ],
    ),
    (
        "0.1.14",
        "ранее",
        &[
            "В настройках, в категории «Левая панель», появился переключатель «Скрывать левую и верхнюю панели»: панели прячутся за края окна и плавно выезжают, когда курсор подходит к левому или верхнему краю. Работает во всех разделах, включая витрины.",
            "Часы на витринах («Винил», «Постер», «Волны») теперь без тёмной подложки — только время и дата поверх фона.",
            "Фотография исполнителя на «Постере» оформлена в том же стиле, что и обложка: квадратный снимок в рамке-«полароиде», чуть наклонённый, с подписью «Исполнитель».",
        ],
    ),
    (
        "0.1.13",
        "ранее",
        &[
            "Настройки разложены по отдельным категориям: «Обновление», «Воспроизведение», «Витрины и панели», «Винил», «Постер», «Волны», «Фоны витрин», «Текст песен», «Размеры кнопок», «Часы», «Левая панель», «Главная страница», «Плейлисты года», «Устройство вывода», «Аккаунт», «Система» и «О программе».",
            "Новые ползунки размера текста песен: на «Виниле» (и в правой панели «Текст»), на «Постере» и на «Волнах».",
            "Новые ползунки размера кнопок: колокольчик, часы, поисковая строка, кнопка «Назад», логотип, «Любимые треки» и «Настройки».",
            "Верхнюю панель с поиском и правую панель «Очередь / Недавно / Текст» теперь можно скрывать на «Виниле», «Постере» и «Волнах» отдельными переключателями; при скрытой верхней панели три кружка окна появляются при наведении на верхний край.",
            "Часы на витринах перенесены на сам экран: для «Винила», «Постера» и «Волн» выбирается своё место — сверху справа, сверху по центру, снизу справа или снизу слева.",
            "На «Постере» при широком окне справа от обложки появляется круглая фотография исполнителя (пока фото грузится — буква имени).",
            "Затемнение фона на «Виниле» и «Постере» привязано к общему ползунку «Затемнение фона»: при 0% исчезают и нижний, и левый градиенты под текстом.",
        ],
    ),
    (
        "0.1.12",
        "ранее",
        &[
            "В настройках фона витрин появились тематические фоны, которые рисуются без картинок: у «Винила» — «Дерево (проигрыватель)» и «Тёмное дерево» (корпус проигрывателя с досками, волокнами и винтиками), у «Постера» — «Доска (пробковая)» и «Доска (тёмная)» (доска в рамке с цветными кнопками-пинами), у «Волн» — «Море» и «Море (закат)» (ночное небо с луной или закат с солнцем, дорожка на воде и бегущие волны).",
            "Для «Винила», «Постера» и «Волн» добавлен ползунок «Затемнение фона» (от 0% до 100%): затемняющий градиент можно ослабить или отключить совсем.",
        ],
    ),
    (
        "0.1.11",
        "ранее",
        &[
            "На экране «Волны» текст песни теперь справа, а круг со спектром и винилом стал крупнее и занимает левую часть экрана.",
            "На экране «Постер» под названием и метаданными трека появился текст песни с кнопкой «Обновить».",
            "В настройках, в разделе «Витрины и нижняя панель», для «Винила», «Постера» и «Волн» можно выбрать фон: обложка текущего трека, фото исполнителя из Spotify или своё изображение (PNG/JPEG) с компьютера. Пока фото или файл не загружены, показывается обложка.",
        ],
    ),
    (
        "0.1.10",
        "ранее",
        &[
            "В настройках появился выбор, с какой стороны показывать обложку на «Постере» — справа или слева; текст, перемотка и управление при этом переезжают на противоположную сторону.",
            "Для «Постера» и «Волн» добавлены ползунки «Размер элементов управления» (от 0,7× до 1,5×): они масштабируют перемотку, кнопки транспорта, ряд кнопок нижней панели и громкость на этих экранах.",
        ],
    ),
    (
        "0.1.9",
        "ранее",
        &[
            "Текст песни на «Виниле» больше не в рамке и без отдельной карточки — идёт единым блоком с остальным содержимым экрана, а «Обновить» стал простой текстовой ссылкой.",
            "В настройках появился ползунок «Размер элементов управления в «Виниле»» (от 0,7× до 1,5×): он меняет размер перемотки, кнопок транспорта, ряда кнопок нижней панели и громкости.",
            "В настройках можно выбрать, с какой стороны показывать диск в режиме «Большой диск» — справа или слева; управление и текст при этом остаются в соседней колонке.",
        ],
    ),
    (
        "0.1.8",
        "ранее",
        &[
            "Режим «Большой диск» на «Виниле»: диск всегда справа, а слева — перемотка, управление, кнопки нижней панели и текст трека с текстом песни под ними.",
            "При растягивании окна на большой экран диск, кнопки, шрифты и ползунки масштабируются пропорционально вместе с окном.",
            "В настройках теперь две отдельные галочки: скрывать нижнюю панель на «Виниле», «Постере» и «Волнах» — и автоскрытие нижней панели в остальных разделах. Каждую можно включить или выключить отдельно.",
        ],
    ),
    (
        "0.1.7",
        "ранее",
        &[
            "Скорость вращения винила настраивается в настройках: от 0,25× до 3× (1× — как пластинка на 33⅓ об/мин).",
            "Автоскрытие нижней панели: на экранах «Винил», «Постер» и «Волны» панель убрана совсем, а все её кнопки — перемешивание, DJ, очередь, текст, мини-плеер, устройство и громкость — переехали на сам экран.",
            "В остальных разделах нижняя панель плавно уезжает вниз после нескольких секунд без движения мыши и возвращается, когда курсор идёт к нижнему краю окна. Отключается галочкой в настройках.",
            "Новый режим «Винила» — «Большой диск»: пластинка занимает больше половины экрана, блоки управления идут под ней, а текст трека и текст песни плывут следом снизу.",
        ],
    ),
    (
        "0.1.6",
        "ранее",
        &[
            "Экран «Винил»: обложка превращается в крутящийся виниловый диск со скоростью 33⅓ об/мин — с бороздками, бликом, шпинделем и тонармом, который следит за прогрессом и приподнимается на паузе.",
            "На паузе диск плавно останавливается, а при возобновлении — так же плавно раскручивается.",
            "Экран «Постер»: кинематографичная типографика, крупное название и исполнитель на фоне обложки, наклонённая карточка-«полароид» и удобное управление внизу.",
            "Экран «Волны»: круговой спектр из живого звука вокруг маленького вращающегося винила, столбики переливаются от зелёного к голубому.",
            "Переключатель «Винил · Постер · Волны» вверху каждого экрана; раскладка сама подстраивается под ширину окна и открытую правую панель.",
            "Клик по обложке в нижней панели по-прежнему открывает «Сейчас играет» (Винил).",
        ],
    ),
    (
        "0.1.5",
        "ранее",
        &[
            "Автообновление: при запуске плеер сам проверяет свежий релиз на GitHub.",
            "Кнопка обновления в верхней панели и раздел «Обновление» в настройках: скачать новый exe, заменить файл и перезапустить плеер.",
            "Версия приложения берётся из Cargo.toml и совпадает с тегом релиза.",
        ],
    ),
    (
        "0.1.4",
        "ранее",
        &[
            "Глобальные медиа-клавиши: играть/пауза, следующий и предыдущий трек — работают, даже когда окно свёрнуто.",
            "Spotify Soloist запускается скрытым дочерним процессом и автоматически завершается вместе со spotylite, даже если приложение закрыли аварийно.",
            "Значок в трее: клик открывает окно, правый клик — мини-плеер, управление треком и выход; закрытие окна прячет его в трей.",
            "Экран «Сейчас играет»: большая обложка и текст песни — открывается кликом по обложке внизу.",
            "Кнопка «Подписаться» на странице исполнителя (нужно один раз переподключить Spotify).",
            "Звоночек в верхней панели: новые релизы — свежие альбомы, синглы и EP, клик открывает релиз.",
            "Клик по любому исполнителю под треком открывает именно его, а не первого.",
            "Правый клик по треку: «Играть», в очередь, в плейлист, в любимые, копировать ссылку.",
            "Правый клик по плейлисту: изменить сведения, удалить, копировать ссылку.",
            "Раздел «О программе» в настройках: «Что нового» и ссылка на GitHub.",
            "Своя сортировка у каждого плейлиста: запоминается и не сбрасывается.",
            "Поиск по названию, исполнителю и альбому внутри плейлиста.",
            "Создание плейлистов прямо из левой панели.",
            "Выбор устройства вывода звука в настройках.",
            "Переключатель треков с пометкой 18+ (explicit).",
        ],
    ),
    (
        "0.1.3",
        "ранее",
        &[
            "Мини-плеер тянется за края и углы, раскладка подстраивается под размер.",
            "Пределы мини-окна: 244×78 … 720×220, размер запоминается.",
            "Зоны ресайза стоят на настоящих краях окна — больше нет дрожания.",
        ],
    ),
    (
        "0.1.2",
        "ранее",
        &[
            "Мини-плеер поверх всех окон: обложка, трек, строка текста, управление.",
            "Своё окно без системного заголовка, «светофор» как в macOS.",
            "Своя иконка приложения и логотип-перо.",
        ],
    ),
];

/// Сколько обложек держим в видеопамяти. Каждая — 64…640 px в RGBA;
/// 240 штук в худшем случае ≈ 60–90 МБ, обычно заметно меньше.
const MAX_TEXTURES: usize = 240;

#[derive(Clone, PartialEq)]
enum View {
    Home,
    Search,
    Liked,
    Playlist(String, String),
    /// Страница исполнителя: id (может быть пустым) и имя.
    Artist(String, String),
    /// Релиз: id (пустой — локальный) и название.
    Album(String, String),
    /// Страница настроек.
    Settings,
    /// «Что нового» — список изменений приложения.
    New,
    /// Экран «Сейчас играет»: обложка-винил и текст песни.
    NowPlaying,
    /// «Постер»: кинематографичная типографика на фоне обложки.
    Poster,
    /// «Волны»: круговой спектр звука вокруг обложки.
    Waves,
}

/// Экраны «витрины» — между ними переключают вкладки вверху экрана.
fn is_stage(v: &View) -> bool {
    matches!(v, View::NowPlaying | View::Poster | View::Waves)
}

/// Где в окне показывать часы (выбирается в настройках).
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ClockPos {
    /// Справа в верхней панели.
    TopRight,
    /// В нижней панели, над названием трека.
    AboveTrack,
    /// В нижней панели, слева от громкости (между волной и громкостью).
    BeforeVolume,
    /// Над ползунком громкости.
    AboveVolume,
    /// Под ползунком громкости.
    BelowVolume,
}

impl Default for ClockPos {
    fn default() -> Self {
        ClockPos::TopRight
    }
}

impl ClockPos {
    fn label(self) -> &'static str {
        match self {
            ClockPos::TopRight => "Справа сверху",
            ClockPos::AboveTrack => "Снизу над треком",
            ClockPos::BeforeVolume => "Слева, между строкой и громкостью",
            ClockPos::AboveVolume => "Сверху над громкостью",
            ClockPos::BelowVolume => "Снизу от громкости",
        }
    }

    fn all() -> [ClockPos; 5] {
        [
            ClockPos::TopRight,
            ClockPos::AboveTrack,
            ClockPos::BeforeVolume,
            ClockPos::AboveVolume,
            ClockPos::BelowVolume,
        ]
    }
}

/// Где на экране-витрине («Винил», «Постер», «Волны») показывать часы.
/// Для каждой витрины выбирается отдельно в настройках.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum StageClockPos {
    TopRight,
    TopCenter,
    BottomRight,
    BottomLeft,
}

impl Default for StageClockPos {
    fn default() -> Self {
        StageClockPos::TopRight
    }
}

impl StageClockPos {
    fn label(self) -> &'static str {
        match self {
            StageClockPos::TopRight => "Сверху справа",
            StageClockPos::TopCenter => "Сверху по центру",
            StageClockPos::BottomRight => "Снизу справа",
            StageClockPos::BottomLeft => "Снизу слева",
        }
    }

    fn all() -> [StageClockPos; 4] {
        [
            StageClockPos::TopRight,
            StageClockPos::TopCenter,
            StageClockPos::BottomRight,
            StageClockPos::BottomLeft,
        ]
    }
}

/// Категория настроек: слева список разделов, справа — содержимое выбранного.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsCat {
    Update,
    Playback,
    Stages,
    Vinyl,
    Poster,
    Waves,
    Backdrops,
    Lyrics,
    Buttons,
    Clock,
    Sidebar,
    Home,
    YearLists,
    Output,
    Account,
    Appearance,
    System,
    About,
}

impl SettingsCat {
    fn all() -> [SettingsCat; 18] {
        [
            SettingsCat::Update,
            SettingsCat::Playback,
            SettingsCat::Stages,
            SettingsCat::Vinyl,
            SettingsCat::Poster,
            SettingsCat::Waves,
            SettingsCat::Backdrops,
            SettingsCat::Lyrics,
            SettingsCat::Buttons,
            SettingsCat::Clock,
            SettingsCat::Sidebar,
            SettingsCat::Home,
            SettingsCat::YearLists,
            SettingsCat::Output,
            SettingsCat::Account,
            SettingsCat::Appearance,
            SettingsCat::System,
            SettingsCat::About,
        ]
    }

    fn label(self) -> &'static str {
        match self {
            SettingsCat::Update => "Обновление",
            SettingsCat::Playback => "Воспроизведение",
            SettingsCat::Stages => "Витрины и панели",
            SettingsCat::Vinyl => "Винил",
            SettingsCat::Poster => "Постер",
            SettingsCat::Waves => "Волны",
            SettingsCat::Backdrops => "Фоны витрин",
            SettingsCat::Lyrics => "Текст песен",
            SettingsCat::Buttons => "Размеры кнопок",
            SettingsCat::Clock => "Часы",
            SettingsCat::Sidebar => "Левая панель",
            SettingsCat::Home => "Главная страница",
            SettingsCat::YearLists => "Плейлисты года",
            SettingsCat::Output => "Устройство вывода",
            SettingsCat::Account => "Аккаунт",
            SettingsCat::Appearance => "Оформление",
            SettingsCat::System => "Система",
            SettingsCat::About => "О программе",
        }
    }
}

/// С какой стороны показывать диск в режиме «Большой диск».
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum DiscSide {
    Right,
    Left,
}

impl Default for DiscSide {
    fn default() -> Self {
        DiscSide::Right
    }
}

impl DiscSide {
    fn label(self) -> &'static str {
        match self {
            DiscSide::Right => "Справа",
            DiscSide::Left => "Слева",
        }
    }

    fn all() -> [DiscSide; 2] {
        [DiscSide::Right, DiscSide::Left]
    }
}

/// Откуда брать фон для экранов-«витрин».
#[derive(Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
enum BackdropKind {
    /// Обложка альбома текущего трека (как раньше).
    #[default]
    Cover,
    /// Фото исполнителя текущего трека из Spotify.
    Artist,
    /// Своё изображение из файла на компьютере.
    Custom,
    /// Тематический фон «Винила»: светлый деревянный корпус проигрывателя.
    Wood,
    /// Тематический фон «Винила»: тёмное, морёное дерево проигрывателя.
    WoodDark,
    /// Тематический фон «Постера»: пробковая доска с кнопками-пинами.
    Board,
    /// Тематический фон «Постера»: тёмная грифельная доска с кнопками-пинами.
    BoardDark,
    /// Тематический фон «Волн»: ночное море с луной и волнами.
    Sea,
    /// Тематический фон «Волн»: море на закате с солнцем у горизонта.
    SeaSunset,
}

impl BackdropKind {
    fn label(self) -> &'static str {
        match self {
            BackdropKind::Cover => "Альбом",
            BackdropKind::Artist => "Исполнитель",
            BackdropKind::Custom => "Своё изображение",
            BackdropKind::Wood => "Дерево (проигрыватель)",
            BackdropKind::WoodDark => "Тёмное дерево",
            BackdropKind::Board => "Доска (пробковая)",
            BackdropKind::BoardDark => "Доска (тёмная)",
            BackdropKind::Sea => "Море",
            BackdropKind::SeaSunset => "Море (закат)",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            BackdropKind::Cover => "Обложка альбома текущего трека",
            BackdropKind::Artist => "Фото исполнителя текущего трека из Spotify",
            BackdropKind::Custom => "Свой файл PNG или JPEG с компьютера",
            BackdropKind::Wood => {
                "Светлый деревянный корпус проигрывателя: доски, волокна и тёплый блик"
            }
            BackdropKind::WoodDark => {
                "Тёмный морёный корпус проигрывателя: почти чёрное дерево с волокнами"
            }
            BackdropKind::Board => {
                "Пробковая доска в деревянной рамке с цветными кнопками-пинами"
            }
            BackdropKind::BoardDark => {
                "Тёмная грифельная доска в рамке с цветными кнопками-пинами"
            }
            BackdropKind::Sea => "Ночное море: звёздное небо, луна и волны",
            BackdropKind::SeaSunset => {
                "Море на закате: тёплое небо, солнце у горизонта и волны"
            }
        }
    }

    fn all() -> [BackdropKind; 3] {
        [BackdropKind::Cover, BackdropKind::Artist, BackdropKind::Custom]
    }

    /// Тематический фон, который рисуется процедурно, а не берётся из картинки.
    fn is_theme(self) -> bool {
        matches!(
            self,
            BackdropKind::Wood
                | BackdropKind::WoodDark
                | BackdropKind::Board
                | BackdropKind::BoardDark
                | BackdropKind::Sea
                | BackdropKind::SeaSunset
        )
    }
}

/// Выбор фона для одной витрины: откуда брать картинку и путь к своему файлу.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct BackdropPref {
    kind: BackdropKind,
    /// Путь к своему изображению (используется только при `kind == Custom`).
    file: String,
}

/// Настройки приложения — хранятся в `%APPDATA%\MoyPleer\settings.json`.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings {
    /// Показывать часы.
    clock: bool,
    clock_pos: ClockPos,
    /// Категории на главной.
    show_daily: bool,
    show_years: bool,
    show_mine: bool,
    /// Избранные плейлисты в левой панели.
    show_favorites: bool,
    /// Только крупные обложки в левой панели.
    compact_side: bool,
    /// Размер крупных обложек в узкой панели.
    cover_sz: f32,
    /// Ширина левой панели (запоминается после перетаскивания).
    sidebar_w: f32,
    /// Ссылки на «Твой топ» из Spotify — по одной на строку.
    year_links: String,
    /// id избранных плейлистов.
    pinned: Vec<String>,
    /// Показывать треки с пометкой 18+ (explicit).
    explicit: bool,
    /// Порядок плейлистов в левой панели (id), задаётся перетаскиванием.
    order: Vec<String>,
    /// Своя сортировка у каждого экрана: ключ — плейлист/страница,
    /// значение — режим и направление. Так сортировки не сбрасываются
    /// при переходе между плейлистами и после перезапуска.
    sorts: BTreeMap<String, (SortMode, bool)>,
    /// Закрывать окно (красный кружок) в трей, а не выходить из приложения.
    close_to_tray: bool,
    /// Скорость вращения винила: множитель к 33⅓ об/мин.
    spin_speed: f32,
    /// Автоскрытие нижней панели: на витринах все её кнопки переезжают на экран.
    auto_hide_bar: bool,
    /// Автоскрытие нижней панели в остальных разделах (не на витринах).
    auto_hide_pages: bool,
    /// Режим «Винила» с огромным диском: диск занимает пол-экрана и больше,
    /// управление под ним, а текст трека идёт следом снизу.
    vinyl_big: bool,
    /// С какой стороны диск в режиме «Большой диск».
    vinyl_disc_side: DiscSide,
    /// Размер элементов управления на экране «Винил»: множитель к базовому.
    vinyl_controls_scale: f32,
    /// Размер элементов управления на «Постере».
    poster_controls_scale: f32,
    /// С какой стороны обложка на «Постере».
    poster_cover_side: DiscSide,
    /// Размер элементов управления на «Волнах».
    waves_controls_scale: f32,
    /// Фон экрана «Винил».
    backdrop_vinyl: BackdropPref,
    /// Фон экрана «Постер».
    backdrop_poster: BackdropPref,
    /// Фон экрана «Волны».
    backdrop_waves: BackdropPref,
    /// Затемнение фона на «Виниле»: 0 — без затемнения, 1 — как обычно.
    backdrop_dim_vinyl: f32,
    /// Затемнение фона на «Постере»: 0 — без затемнения, 1 — как обычно.
    backdrop_dim_poster: f32,
    /// Затемнение фона на «Волнах»: 0 — без затемнения, 1 — как обычно.
    backdrop_dim_waves: f32,
    /// Скрывать верхнюю панель (поиск и кнопки) на витринах: она выезжает
    /// при наведении курсора на верхний край окна.
    hide_top_stage: bool,
    /// Скрывать левую панель на витринах: она выезжает при наведении
    /// курсора на левый край окна.
    hide_left_stage: bool,
    /// Скрывать правую панель (очередь, недавнее, текст) на витринах.
    hide_right_stage: bool,
    /// Скрывать верхнюю и левую панели: они выезжают при наведении
    /// курсора на верхний или левый край окна.
    hide_side_panels: bool,
    /// Где показывать часы на каждой витрине.
    clock_vinyl: StageClockPos,
    clock_poster: StageClockPos,
    clock_waves: StageClockPos,
    /// Размер текста песни: винил и правая панель, «Постер», «Волны».
    lyrics_scale: f32,
    lyrics_scale_poster: f32,
    lyrics_scale_waves: f32,
    /// Размеры элементов интерфейса: колокольчик, часы, поиск, «назад»,
    /// логотип, кнопки «Любимые треки» и «Настройки».
    bell_scale: f32,
    clock_scale: f32,
    search_scale: f32,
    back_scale: f32,
    logo_scale: f32,
    nav_liked_scale: f32,
    nav_settings_scale: f32,
    /// Основной цвет интерфейса (фон) в HEX (`#rrggbb`).
    main_color: String,
    /// Цвет акцента интерфейса в HEX (`#rrggbb`).
    accent_color: String,
    /// Discord Rich Presence: показывать в Discord, что слушаешь трек.
    discord_rpc: bool,
    /// Application ID приложения Discord (числовой id из Developer Portal).
    discord_client_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clock: true,
            clock_pos: ClockPos::TopRight,
            show_daily: true,
            show_years: true,
            show_mine: true,
            show_favorites: true,
            compact_side: false,
            cover_sz: 132.0,
            sidebar_w: 236.0,
            year_links: String::new(),
            pinned: Vec::new(),
            explicit: true,
            order: Vec::new(),
            sorts: BTreeMap::new(),
            close_to_tray: true,
            spin_speed: 1.0,
            auto_hide_bar: true,
            auto_hide_pages: true,
            vinyl_big: false,
            vinyl_disc_side: DiscSide::Right,
            vinyl_controls_scale: 1.0,
            poster_controls_scale: 1.0,
            poster_cover_side: DiscSide::Right,
            waves_controls_scale: 1.0,
            backdrop_vinyl: BackdropPref::default(),
            backdrop_poster: BackdropPref::default(),
            backdrop_waves: BackdropPref::default(),
            backdrop_dim_vinyl: 1.0,
            backdrop_dim_poster: 1.0,
            backdrop_dim_waves: 1.0,
            hide_top_stage: false,
            hide_left_stage: false,
            hide_right_stage: false,
            hide_side_panels: false,
            clock_vinyl: StageClockPos::TopRight,
            clock_poster: StageClockPos::TopRight,
            clock_waves: StageClockPos::TopRight,
            lyrics_scale: 1.0,
            lyrics_scale_poster: 1.0,
            lyrics_scale_waves: 1.0,
            bell_scale: 1.0,
            clock_scale: 1.0,
            search_scale: 1.0,
            back_scale: 1.0,
            logo_scale: 1.0,
            nav_liked_scale: 1.0,
            nav_settings_scale: 1.0,
            main_color: MAIN_DEFAULT_HEX.to_string(),
            accent_color: ACCENT_DEFAULT_HEX.to_string(),
            discord_rpc: false,
            discord_client_id: String::new(),
        }
    }
}

fn settings_file() -> std::path::PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(base).join("MoyPleer").join("settings.json")
}

/// История прослушивания для вкладки «Недавно». Spotify Web API отдаёт
/// `/me/player/recently-played` из России 403, поэтому копим её сами.
fn recent_file() -> std::path::PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(base).join("MoyPleer").join("recent.json")
}

fn load_recent() -> Vec<api::Track> {
    std::fs::read_to_string(recent_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_recent(list: &[api::Track]) {
    if let Ok(s) = serde_json::to_string(list) {
        let _ = std::fs::write(recent_file(), s);
    }
}

impl Settings {
    fn load() -> Self {
        std::fs::read_to_string(settings_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let path = settings_file();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }
}

/// Достаёт id плейлистов из ссылок вида `open.spotify.com/playlist/<id>`
/// или `spotify:playlist:<id>`. Пустые/непонятные строки пропускаем.
fn year_link_ids(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let raw = if let Some(pos) = line.find("spotify:playlist:") {
            &line[pos + "spotify:playlist:".len()..]
        } else if let Some(pos) = line.find("/playlist/") {
            &line[pos + "/playlist/".len()..]
        } else {
            line
        };
        let id: String = raw
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if id.len() == 22 && !out.contains(&id) && out.len() < 4 {
            out.push(id);
        }
    }
    out
}

#[derive(PartialEq)]
enum Screen {
    Login,
    LoggingIn,
    SoloistKey,
    Main,
}

/// Вкладки правой панели.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Queue,
    Recent,
    Lyrics,
}

/// Три состояния кнопки перемешивания, как в Spotify:
/// выкл → обычное → умное (с похожими треками).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShuffleMode {
    Off,
    On,
    Smart,
}

impl ShuffleMode {
    fn is_on(self) -> bool {
        !matches!(self, ShuffleMode::Off)
    }

    fn is_smart(self) -> bool {
        matches!(self, ShuffleMode::Smart)
    }
}

/// Сортировка списка треков: как в Spotify отдал, либо по полю.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SortMode {
    Default,
    Title,
    Artist,
    Album,
    Duration,
}

impl SortMode {
    fn label(self) -> &'static str {
        match self {
            SortMode::Default => "По умолчанию",
            SortMode::Title => "Название",
            SortMode::Artist => "Исполнитель",
            SortMode::Album => "Альбом",
            SortMode::Duration => "Длительность",
        }
    }

    fn all() -> [SortMode; 5] {
        [
            SortMode::Default,
            SortMode::Title,
            SortMode::Artist,
            SortMode::Album,
            SortMode::Duration,
        ]
    }
}

/// Контекстное меню трека (правый клик по строке списка).
#[derive(Clone)]
struct TrackMenu {
    pos: egui::Pos2,
    track: api::Track,
    /// Открыт подраздел «Добавить в плейлист».
    playlists: bool,
    /// Строка очереди, по которой кликнули правой кнопкой (для «Убрать из очереди»).
    queue_idx: Option<usize>,
    /// Когда меню открыли — чтобы клик, которым его открыли, не закрыл его.
    opened: Instant,
}

/// Контекстное меню плейлиста (правый клик в списке слева или на главной).
#[derive(Clone)]
struct PlaylistMenu {
    pos: egui::Pos2,
    pl: api::Playlist,
    /// Когда меню открыли — чтобы клик, которым его открыли, не закрыл его.
    opened: Instant,
}

/// Пункт контекстного меню: иконка слева, подпись, стрелка подраздела.
fn menu_item(ui: &mut egui::Ui, icon: &str, text: &str, arrow: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), 30.0),
        Sense::click(),
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(7), card_hover());
    }
    let p = ui.painter();
    if !icon.is_empty() {
        p.text(
            egui::pos2(rect.left() + 15.0, rect.center().y),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(12.5),
            if resp.hovered() { txt() } else { muted() },
        );
    }
    let tx = rect.left() + if icon.is_empty() { 14.0 } else { 32.0 };
    let tp = p.with_clip_rect(Rect::from_min_max(
        egui::pos2(tx, rect.top()),
        egui::pos2(rect.right() - 22.0, rect.bottom()),
    ));
    tp.text(
        egui::pos2(tx, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.8),
        txt(),
    );
    if arrow {
        p.text(
            egui::pos2(rect.right() - 12.0, rect.center().y),
            Align2::CENTER_CENTER,
            "›",
            FontId::proportional(15.0),
            muted(),
        );
    }
    resp.clicked()
}

fn menu_sep(ui: &mut egui::Ui) {
    ui.add_space(3.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(0), stroke_col());
    ui.add_space(3.0);
}

/// Палитра из готовых цветов + выбор своего (палитра или HEX-поле).
fn color_picker(
    ui: &mut egui::Ui,
    value: &mut String,
    presets: &[(&str, &str)],
    default_rgb: [u8; 3],
    hint: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for (name, hex) in presets {
            let col = parse_hex_color(hex)
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(txt());
            let active = value.trim().eq_ignore_ascii_case(hex);
            let b = egui::Button::new("")
                .fill(col)
                .corner_radius(7)
                .stroke(Stroke::new(
                    if active { 2.0_f32 } else { 1.0_f32 },
                    if active { txt() } else { overlay_alpha(36) },
                ))
                .min_size(Vec2::new(34.0, 24.0));
            if ui.add(b).on_hover_text(*name).clicked() {
                *value = hex.to_string();
                changed = true;
            }
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Свой цвет:").size(12.5).color(txt()));
        let mut rgb = parse_hex_color(value).unwrap_or(default_rgb);
        if ui
            .color_edit_button_srgb(&mut rgb)
            .on_hover_text("Палитра")
            .changed()
        {
            *value = color_hex(Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
            changed = true;
        }
        if ui
            .add(
                egui::TextEdit::singleline(value)
                    .desired_width(96.0)
                    .font(FontId::monospace(12.5))
                    .text_color(txt())
                    .hint_text(hint),
            )
            .on_hover_text("HEX-код вида #rrggbb")
            .changed()
        {
            changed = true;
        }
    });
    changed
}

/// Кнопка обновления: акцентная (главное действие) или обычная.
fn upd_button(ui: &mut egui::Ui, text: &str, primary: bool) -> egui::Response {
    let (fill, col) = if primary {
        (accent(), on_accent())
    } else {
        (card(), txt())
    };
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).strong().color(col))
            .fill(fill)
            .corner_radius(8)
            .min_size(Vec2::new(0.0, 28.0)),
    )
}

/// Состояние обновления для интерфейса.
#[derive(Clone)]
enum UpdState {
    Idle,
    Checking,
    UpToDate,
    /// На GitHub есть более новый релиз.
    Available(update::Release),
    /// Новый exe скачивается в фоне.
    Downloading(update::Release),
    /// Новый exe скачан и ждёт установки.
    Ready(update::Release, std::path::PathBuf),
    /// Ошибка проверки или установки.
    Failed(String),
}

/// Сообщение в чате с DJ: от пользователя или от DJ.
struct DjMsg {
    user: bool,
    text: String,
}

/// Чего DJ-чат ждёт от фонового потока Spotify.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DjPending {
    /// Поиск по запросу «включи …»: первый результат сразу играет.
    Play,
    /// Поиск по запросу «добавь в очередь …»: нужен только первый результат.
    QueueSearch,
    /// Трек найден и отправлен в очередь Spotify.
    Queue,
    /// Ищем похожий трек и ставим его следующим.
    Similar,
}

/// Как долго ждём ответа Spotify на запрос из чата, прежде чем сдаться.
const DJ_PENDING_TIMEOUT: Duration = Duration::from_secs(20);
/// Сколько держать кнопку DJ, чтобы открылся чат (короткий клик — Spotify DJ).
const DJ_LONG_PRESS: Duration = Duration::from_millis(450);

struct App {
    ctx: egui::Context,
    screen: Screen,
    err: Option<String>,
    tokens: Arc<Mutex<oauth::Tokens>>,
    auth_tx: Sender<Result<oauth::Tokens, String>>,
    auth_rx: Receiver<Result<oauth::Tokens, String>>,

    api_tx: Option<Sender<api::Req>>,
    api_rx: Receiver<api::Evt>,
    img_tx: Option<Sender<api::Req>>,
    ctrl_tx: Option<Sender<api::Req>>,
    ctrl_rx: Receiver<api::Evt>,
    search_tx: Option<Sender<api::Req>>,
    search_rx: Receiver<api::Evt>,
    mix_tx: Option<Sender<api::Req>>,
    mix_rx: Receiver<api::Evt>,
    pl_tx: Option<Sender<player::Cmd>>,
    pl_rx: Receiver<player::Evt>,

    /// Открыта правая панель («Очередь», «Недавно», «Текст»).
    queue_open: bool,
    /// Какая вкладка открыта в правой панели.
    panel: PanelTab,
    queue: Vec<api::Track>,
    queue_tx: Sender<Vec<api::Track>>,
    queue_rx: Receiver<Vec<api::Track>>,
    queue_loading: bool,
    /// Локальный порядок очереди: пользователь переставлял строки или
    /// добавлял треки («Играть следующим» / «В очередь»). Пока флаг стоит,
    /// обновления из Soloist не затирают список.
    queue_local: bool,
    /// Индекс строки очереди, которую сейчас тянут мышью.
    queue_dragging: Option<usize>,
    /// Какой трек мы только что принудительно запустили из локальной
    /// очереди и когда — чтобы старые события состояния не откатывали его.
    queue_force: Option<(String, Instant)>,
    /// Ближайшие треки очереди Soloist — чтобы заранее знать следующий трек.
    upcoming: Vec<api::Track>,
    upcoming_tx: Sender<(Vec<api::Track>, Option<(String, u32)>)>,
    upcoming_rx: Receiver<(Vec<api::Track>, Option<(String, u32)>)>,
    upcoming_pending: bool,
    /// Настоящая длительность воспроизведения текущего трека по Soloist:
    /// (uri трека, мс). Оценка конца трека для предзагрузки идёт по ней.
    real_dur: Option<(String, u32)>,
    /// Когда последний раз запрашивали очередь Soloist.
    upcoming_at: Instant,
    /// Следующий трек показан оптимистично в конце текущего и ждёт
    /// подтверждения из Evt::Player: (его uri, uri прежнего трека, когда).
    pending_confirm: Option<(String, String, Instant)>,
    /// Недавно прослушанные треки (Web API).
    recent: Vec<api::Track>,
    recent_loading: bool,
    /// Текст текущей песни.
    lyrics: Option<api::Lyrics>,
    lyrics_loading: bool,
    /// Последняя подсвеченная строка — чтобы не дёргать прокрутку каждый кадр.
    lyrics_cur: Option<usize>,
    /// Текущее смещение прокрутки текста (сглаживается к нужной строке).
    lyr_scroll: f32,
    /// Пользователь листает текст сам — авто-прокрутка на паузе.
    lyr_free: bool,
    /// Открыт мини-плеер — маленькое окно поверх всех окон.
    mini_open: bool,
    /// Позиция, с которой открылось мини-окно (чтобы оно не прыгало).
    mini_pos: Option<egui::Pos2>,
    /// Последний размер мини-окна: пользователь может его сжать, и после
    /// повторного открытия окно должно быть таким же.
    mini_size: egui::Vec2,
    /// Мини-окно только что открыли: размер и позицию задаём один раз.
    /// Если писать их каждый кадр, окно дёргается при перетаскивании края.
    mini_fresh: bool,
    /// Устройства Spotify и открыт ли список выбора устройства.
    devices: Vec<api::Device>,
    dev_open: bool,
    /// Открыт «звоночек» справа сверху: выпадающий список новых релизов.
    bell_open: bool,
    /// Прямоугольник кнопки-звоночка: клик по нему не должен закрывать меню.
    bell_btn_rect: Option<Rect>,
    /// Новые релизы (альбомы, синглы, EP) для звоночка.
    new_releases: Vec<api::NewRelease>,
    new_releases_loading: bool,
    /// Когда релизы последний раз получены — чтобы не дёргать сеть часто.
    new_releases_at: Option<Instant>,

    key_input: String,
    device_id: Option<String>,
    last_poll: Instant,
    last_dev_poll: Instant,
    /// Профиль не загрузился (например, 429) — пробуем позже.
    last_profile_poll: Instant,
    /// Запрос состояния уже в работе — не копим их в очереди при лимитах Spotify.
    state_pending: bool,
    pos_at: Instant,
    /// Тянут ползунок перемотки — опрос состояния не должен сбивать позицию.
    seeking: bool,
    /// После перемотки Spotify отдаёт старую позицию пару секунд — игнорируем.
    seek_until: Option<Instant>,

    profile: api::Profile,
    playlists: Vec<api::Playlist>,
    /// Подборки Spotify для главной (миксы дня и итоги года).
    home_sections: Vec<api::HomeSection>,
    /// Пытались ли уже подтянуть настоящие «Миксы дня» в этой сессии.
    daily_harvested: bool,

    view: View,
    /// Выбранная категория на странице настроек.
    settings_cat: SettingsCat,
    /// История переходов для кнопки «назад».
    history: Vec<View>,
    /// Загруженная страница исполнителя (шапка, топ, релизы).
    artist: Option<api::Artist>,
    /// Данные релиза, открытого из звоночка, — чтобы шапка релиза
    /// (обложка, исполнитель, год) была видна ещё до загрузки треков.
    album_release: Option<api::NewRelease>,
    tracks: Vec<api::Track>,
    playing_list: Vec<api::Track>,

    search: String,
    last_query: String,
    search_due: Option<Instant>,
    loading: bool,

    now: Option<api::Track>,
    playing: bool,
    shuffle: ShuffleMode,
    sort: SortMode,
    sort_desc: bool,
    /// Сейчас играет официальный DJ-плейлист Spotify.
    dj: bool,
    /// DJ сейчас говорит (вместо трека — голосовая вставка).
    dj_talk: bool,
    /// С какого момента в «item» нет трека — чтобы не мигать на смене трека.
    dj_talk_at: Option<Instant>,
    /// Открыт чат с DJ (оверлей поверх главного окна).
    dj_chat: bool,
    /// История сообщений чата с DJ.
    dj_msgs: Vec<DjMsg>,
    /// Текст, набранный в поле ввода чата.
    dj_input: String,
    /// Поставить фокус в поле ввода чата (при открытии и после отправки).
    dj_focus: bool,
    /// Ожидаемый ответ Spotify на запрос из чата: (что ждём, запрос, когда начали).
    dj_pending: Option<(DjPending, String, Instant)>,
    /// Отдельный поток Spotify для запросов из DJ-чата (поиск не тормозит остальное).
    dj_tx: Option<Sender<api::Req>>,
    dj_rx: Receiver<api::Evt>,
    /// События голосового ввода (запись с микрофона, whisper, прогресс загрузки).
    voice_tx: Sender<dj::VoiceEvt>,
    voice_rx: Receiver<dj::VoiceEvt>,
    /// Флаг досрочной остановки записи с микрофона.
    voice_stop: Arc<AtomicBool>,
    /// Идёт голосовой ввод: запись, скачивание whisper или распознавание.
    voice_busy: bool,
    /// Сейчас микрофон пишет звук (а не идёт распознавание).
    voice_recording: bool,
    /// Подпись состояния голосового ввода.
    voice_status: Option<String>,
    /// Когда нажали кнопку DJ (для определения долгого нажатия).
    dj_press_at: Option<Instant>,
    /// Долгое нажатие на DJ уже сработало — отпускание не включает DJ.
    dj_press_used: bool,
    /// Отладочный режим `--fast`: опрашивать Spotify часто даже в фоне.
    fast_poll: bool,
    /// Видимость «светофора» в углу (плавно появляется у верхнего края).
    title_alpha: f32,
    /// Играет именно наше устройство Spotylite (а не телефон/другой компьютер).
    playback_ours: bool,
    /// Сколько треков прошло с момента последней «умной» вставки.
    smart_mark: u32,
    last_pick: Instant,
    heard: VecDeque<String>,
    toast: Option<(String, Instant)>,
    pos: u32,
    dur: u32,
    volume: u8,
    /// Громкость до нажатия на динамик — чтобы вернуть её после mute.
    vol_before_mute: u8,
    /// Пока идёт установка громкости, сервер ещё отдаёт старое значение —
    /// не даём опросу откатить только что выставленный ползунок.
    vol_hold: Option<Instant>,
    liked: HashSet<String>,
    liked_tracks: Vec<api::Track>,
    liked_loaded: bool,
    liked_busy: bool,

    textures: HashMap<String, egui::TextureHandle>,
    /// Иконка GitHub — грузится один раз, из вшитого PNG.
    github_tex: Option<egui::TextureHandle>,
    /// Когда обложка последний раз рисовалась — для вытеснения старых.
    tex_used: HashMap<String, u64>,
    tex_tick: u64,
    requested_images: HashSet<String>,
    /// Сколько раз обложка не скачалась и когда пробовать снова.
    img_tries: HashMap<String, (u8, Instant)>,
    /// Ссылки на фото исполнителей для фона витрин (ключ трека -> URL).
    artist_art: HashMap<String, Option<String>>,
    /// Уже запрашивали фото исполнителя по этому ключу.
    artist_art_asked: HashSet<String>,
    /// Живой спектр звука для полосы перемотки.
    vis: visualizer::Visualizer,
    /// Угол поворота винила и его текущая угловая скорость (рад/с).
    spin_angle: f32,
    spin_speed: f32,
    /// Сглаженные уровни полос для экрана «Волны».
    wave_vals: Vec<f32>,
    /// Когда пользователь последний раз шевелил мышью или жал клавиши —
    /// для автоскрытия нижней панели.
    last_activity: Instant,
    /// Текущая высота нижней панели (плавно едет к 110 или 0).
    bar_h: f32,
    /// Скрытие верхней и левой панелей: открыты ли они сейчас курсором.
    side_open: bool,
    top_open: bool,
    /// Текущая ширина левой панели (0 — спрятана, идёт выезд).
    side_w_anim: f32,
    /// Текущая высота верхней панели (0 — спрятана, идёт выезд).
    top_h_anim: f32,
    settings: Settings,
    /// Когда настройки изменились — сохраняем чуть позже (при перетаскивании
    /// края панели не пишем файл на каждый кадр).
    settings_dirty: Option<Instant>,
    /// id плейлиста, который сейчас тянут мышью в левой панели.
    dragging: Option<String>,

    /// Фильтр по трекам внутри открытого плейлиста.
    pl_search: String,
    /// Фильтр по трекам в правой панели «Очередь».
    queue_filter: String,
    /// После «Очистить очередь»: остановить воспроизведение, когда кончится
    /// текущий трек (Spotify не умеет удалять треки из очереди сам).
    queue_stop: bool,
    /// Диалог создания плейлиста.
    pl_dialog: bool,
    pl_name: String,
    pl_desc: String,
    pl_private: bool,
    pl_creating: bool,
    pl_err: Option<String>,
    /// Какой плейлист редактируем (None — диалог создания нового).
    pl_edit_id: Option<String>,
    /// Плейлист, удаление которого сейчас подтверждают.
    pl_delete: Option<api::Playlist>,
    pl_deleting: bool,

    /// Контекстное меню трека (правый клик по строке).
    track_menu: Option<TrackMenu>,
    /// Контекстное меню плейлиста.
    pl_menu: Option<PlaylistMenu>,

    /// События трея и медиа-клавиш из системного потока.
    shell_rx: Receiver<shell::ShellEvent>,
    /// Главное окно спрятано в трей.
    hidden: bool,
    /// Приложение действительно закрывается (а не прячется в трей).
    quitting: bool,
    /// Шарик «свёрнут в трей» уже показан в этой сессии.
    tray_hint_shown: bool,
    /// Запрос подписки/отписки на исполнителя уже в работе.
    artist_follow_busy: bool,

    /// Автообновление: канал фоновой проверки и загрузки.
    upd_tx: Sender<update::Evt>,
    upd_rx: Receiver<update::Evt>,
    upd_state: UpdState,
    /// Проверка запущена кнопкой в настройках — о результате сообщаем тостом.
    upd_manual: bool,

    /// Канал фонового потока Discord Rich Presence.
    discord_tx: Sender<discord::Cmd>,
    /// Подпись последнего отправленного в Discord статуса.
    discord_sig: String,
    /// Прогресс плавного перехода между витринами (0 — начало, 1 — конец).
    stage_anim: f32,
    /// Последняя применённая пара (основной цвет, акцент) — чтобы перекрашивать
    /// стандартные виджеты egui при смене темы.
    theme_sig: (u32, u32),
}

impl App {
    /// Трек из очереди Soloist → обычный `api::Track` (как его отдаёт Web API,
    /// только без id исполнителей/альбома — их добавит подтверждение).
    fn track_from_queue_item(q: player::QueueItem) -> api::Track {
        let artist_names: Vec<String> = q
            .artists
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        api::Track {
            uri: q.uri,
            name: q.name,
            artists: q.artists,
            album: q.album,
            image: q.image.clone(),
            image_big: q.image_big.or(q.image),
            duration_ms: q.duration_ms,
            release_year: None,
            artist_id: None,
            artist_names,
            artist_ids: Vec::new(),
            album_id: None,
            explicit: false,
        }
    }

    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        style(&cc.egui_ctx);
        let (auth_tx, auth_rx) = channel();
        let (_, api_rx) = channel();
        let (_, ctrl_rx) = channel();
        let (_, search_rx) = channel();
        let (_, mix_rx) = channel();
        let (_, dj_rx) = channel();
        let (_, pl_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        let (upcoming_tx, upcoming_rx) = channel();
        let (upd_tx, upd_rx) = channel();
        let (voice_tx, voice_rx) = channel();
        let tokens = Arc::new(Mutex::new(oauth::Tokens::default()));
        let new_releases = api::cached_new_releases();
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            screen: Screen::Login,
            err: None,
            tokens,
            auth_tx,
            auth_rx,
            api_tx: None,
            api_rx,
            img_tx: None,
            ctrl_tx: None,
            ctrl_rx,
            search_tx: None,
            search_rx,
            mix_tx: None,
            mix_rx,
            pl_tx: None,
            pl_rx,
            queue_open: false,
            panel: PanelTab::Queue,
            queue: Vec::new(),
            queue_tx,
            queue_rx,
            queue_loading: false,
            queue_local: false,
            queue_dragging: None,
            queue_force: None,
            upcoming: Vec::new(),
            upcoming_tx,
            upcoming_rx,
            upcoming_pending: false,
            real_dur: None,
            upcoming_at: Instant::now() - Duration::from_secs(60),
            pending_confirm: None,
            queue_filter: String::new(),
            queue_stop: false,
            recent: load_recent(),
            recent_loading: false,
            lyrics: None,
            lyrics_loading: false,
            lyrics_cur: None,
            lyr_scroll: 0.0,
            lyr_free: false,
            mini_open: false,
            mini_pos: None,
            mini_size: egui::vec2(MINI_W, MINI_H),
            mini_fresh: false,
            devices: Vec::new(),
            dev_open: false,
            bell_open: false,
            bell_btn_rect: None,
            new_releases,
            new_releases_loading: false,
            new_releases_at: None,
            key_input: String::new(),
            device_id: None,
            last_poll: Instant::now(),
            last_dev_poll: Instant::now(),
            last_profile_poll: Instant::now(),
            state_pending: false,
            pos_at: Instant::now(),
            seeking: false,
            seek_until: None,
            profile: Default::default(),
            playlists: Vec::new(),
            home_sections: Vec::new(),
            daily_harvested: false,
            view: View::Home,
            settings_cat: SettingsCat::Update,
            history: Vec::new(),
            artist: None,
            album_release: None,
            tracks: Vec::new(),
            playing_list: Vec::new(),
            search: String::new(),
            last_query: String::new(),
            search_due: None,
            loading: false,
            now: None,
            playing: false,
            shuffle: ShuffleMode::Off,
            sort: SortMode::Default,
            sort_desc: false,
            dj: false,
            dj_talk: false,
            dj_talk_at: None,
            dj_chat: false,
            dj_msgs: Vec::new(),
            dj_input: String::new(),
            dj_focus: false,
            dj_pending: None,
            dj_tx: None,
            dj_rx,
            voice_tx,
            voice_rx,
            voice_stop: Arc::new(AtomicBool::new(false)),
            voice_busy: false,
            voice_recording: false,
            voice_status: None,
            dj_press_at: None,
            dj_press_used: false,
            fast_poll: std::env::args().any(|a| a == "--fast"),
            title_alpha: 0.0,
            playback_ours: false,
            smart_mark: 0,
            last_pick: Instant::now(),
            heard: VecDeque::new(),
            toast: None,
            pos: 0,
            dur: 0,
            volume: 80,
            vol_before_mute: 80,
            vol_hold: None,
            liked: HashSet::new(),
            liked_tracks: Vec::new(),
            liked_loaded: false,
            liked_busy: false,
            textures: HashMap::new(),
            github_tex: None,
            tex_used: HashMap::new(),
            tex_tick: 0,
            requested_images: HashSet::new(),
            img_tries: HashMap::new(),
            artist_art: HashMap::new(),
            artist_art_asked: HashSet::new(),
            vis: visualizer::Visualizer::start(),
            spin_angle: 0.0,
            spin_speed: 0.0,
            wave_vals: vec![0.0; visualizer::BANDS],
            last_activity: Instant::now(),
            bar_h: 110.0,
            side_open: true,
            top_open: true,
            side_w_anim: 0.0,
            top_h_anim: 0.0,
            settings: Settings::load(),
            settings_dirty: None,
            dragging: None,
            pl_search: String::new(),
            pl_dialog: false,
            pl_name: String::new(),
            pl_desc: String::new(),
            pl_private: true,
            pl_creating: false,
            pl_err: None,
            pl_edit_id: None,
            pl_delete: None,
            pl_deleting: false,
            track_menu: None,
            pl_menu: None,
            shell_rx: shell::start(&cc.egui_ctx),
            hidden: false,
            quitting: false,
            tray_hint_shown: false,
            artist_follow_busy: false,
            upd_tx,
            upd_rx,
            upd_state: UpdState::Idle,
            upd_manual: false,
            discord_tx: discord::start(),
            discord_sig: String::new(),
            stage_anim: 1.0,
            theme_sig: (0, 0),
        };
        // Основной цвет и акцент из настроек применяем до первого кадра.
        set_main(&app.settings.main_color);
        set_accent(&app.settings.accent_color);
        app.theme_sig = (
            MAIN_RGB.load(Ordering::Relaxed),
            ACCENT_RGB.load(Ordering::Relaxed),
        );
        style(&cc.egui_ctx);
        // Панели сразу в том состоянии, в котором их просят настройки.
        app.side_open = !app.settings.hide_side_panels;
        app.top_open = !app.settings.hide_side_panels;
        app.side_w_anim = if app.settings.hide_side_panels {
            0.0
        } else {
            app.settings.sidebar_w.clamp(96.0, 460.0)
        };
        app.top_h_anim = if app.settings.hide_side_panels {
            0.0
        } else {
            62.0
        };
        // автовход, если токен уже есть
        if let Some(t) = oauth::load() {
            if oauth::is_fresh(&t) {
                app.tokens = Arc::new(Mutex::new(t));
                app.connect();
            } else {
                app.screen = Screen::LoggingIn;
                let tx = app.auth_tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(oauth::refresh(&t));
                });
            }
        }
        // Отладка: `--panel=queue|recent|lyrics` (или SPOTYLITE_PANEL) —
        // сразу открыть нужную вкладку правой панели.
        let panel_arg = std::env::args()
            .find_map(|a| a.strip_prefix("--panel=").map(String::from))
            .or_else(|| std::env::var("SPOTYLITE_PANEL").ok());
        match panel_arg.as_deref() {
            Some("queue") => {
                app.queue_open = true;
                app.panel = PanelTab::Queue;
                app.refresh_queue();
            }
            Some("recent") => {
                app.queue_open = true;
                app.panel = PanelTab::Recent;
                app.refresh_recent();
            }
            Some("lyrics") => {
                app.queue_open = true;
                app.panel = PanelTab::Lyrics;
            }
            _ => {}
        }
        // Отладка: `--devices` сразу раскрывает список устройств.
        if std::env::args().any(|a| a == "--devices") {
            app.dev_open = true;
            app.ctrl(api::Req::Devices);
        }
        // Проверяем обновления в фоне сразу при запуске.
        app.start_update_check(false);
        app
    }

    /// Спросить у GitHub последний релиз (в фоне).
    fn start_update_check(&mut self, manual: bool) {
        if matches!(
            self.upd_state,
            UpdState::Checking | UpdState::Downloading(_) | UpdState::Ready(..)
        ) {
            return;
        }
        self.upd_state = UpdState::Checking;
        self.upd_manual = manual;
        let tx = self.upd_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let res = update::check();
            let _ = tx.send(update::Evt::Checked(res));
            ctx.request_repaint();
        });
    }

    /// Скачать новый exe релиза в фоне.
    fn start_update_download(&mut self, rel: update::Release) {
        let Some(url) = rel.asset_url.clone() else {
            let msg = "В релизе нет файла spotylite.exe — скачайте вручную".to_string();
            self.upd_state = UpdState::Failed(msg.clone());
            self.toast(msg);
            return;
        };
        self.upd_state = UpdState::Downloading(rel.clone());
        let tx = self.upd_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let dest = update::downloaded_path();
            let res = update::download(&url, &dest)
                .map(|_| (rel.clone(), dest))
                .map_err(|e| (rel, e));
            let _ = tx.send(update::Evt::Downloaded(res));
            ctx.request_repaint();
        });
    }

    /// Запустить установщик-копию и закрыться: он подменит exe и откроет плеер заново.
    fn install_update(&mut self, path: &std::path::Path) {
        let target = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("Не найти файл программы: {e}");
                self.upd_state = UpdState::Failed(msg.clone());
                self.toast(msg);
                return;
            }
        };
        match update::launch_installer(path, &target) {
            Ok(()) => {
                self.settings.save();
                // Закрываемся по-настоящему: не прячем в трей, завершаем Soloist.
                self.quitting = true;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => {
                self.upd_state = UpdState::Failed(e.clone());
                self.toast(e);
            }
        }
    }

    fn connect(&mut self) {
        // каталог: профиль, плейлисты, поиск, обложки
        let (req_tx, req_rx) = channel();
        let (ev_tx, ev_rx) = channel();
        self.api_tx = Some(req_tx);
        self.api_rx = ev_rx;
        api::spawn(self.tokens.clone(), req_rx, ev_tx.clone(), self.ctx.clone());

        // обложки — отдельный поток, чтобы картинки не тормозили каталог
        let (img_tx, img_rx) = channel();
        self.img_tx = Some(img_tx);
        api::spawn_images(ev_tx, img_rx, self.ctx.clone());

        // управление воспроизведением — отдельный поток, чтобы каталог
        // (например, загрузка 3000 любимых) не задерживал опрос состояния
        let (ctrl_tx, ctrl_rx) = channel();
        let (ctrl_ev_tx, ctrl_ev_rx) = channel();
        self.ctrl_tx = Some(ctrl_tx);
        self.ctrl_rx = ctrl_ev_rx;
        api::spawn(self.tokens.clone(), ctrl_rx, ctrl_ev_tx, self.ctx.clone());

        // поиск — свой поток: он должен отвечать, даже пока грузятся любимые
        let (search_tx, search_rx) = channel();
        let (search_ev_tx, search_ev_rx) = channel();
        self.search_tx = Some(search_tx);
        self.search_rx = search_ev_rx;
        api::spawn(self.tokens.clone(), search_rx, search_ev_tx, self.ctx.clone());

        // умный шафл: поиск похожих треков не должен тормозить ни поиск, ни управление
        let (mix_tx, mix_rx) = channel();
        let (mix_ev_tx, mix_ev_rx) = channel();
        self.mix_tx = Some(mix_tx);
        self.mix_rx = mix_ev_rx;
        api::spawn(self.tokens.clone(), mix_rx, mix_ev_tx, self.ctx.clone());

        // DJ-чат: поиск по просьбам из чата не должен ждать ответа каталога
        let (dj_tx, dj_rx) = channel();
        let (dj_ev_tx, dj_ev_rx) = channel();
        self.dj_tx = Some(dj_tx);
        self.dj_rx = dj_ev_rx;
        api::spawn(self.tokens.clone(), dj_rx, dj_ev_tx, self.ctx.clone());

        self.req(api::Req::Profile);
        self.req(api::Req::Playlists);
        self.req(api::Req::HomeSections(year_link_ids(
            &self.settings.year_links,
        )));
        self.start_soloist();
    }

    fn start_soloist(&mut self) {
        if player::load_key().is_none() {
            self.screen = Screen::SoloistKey;
            return;
        }
        self.spawn_soloist();
        self.screen = Screen::Main;
        self.ctrl(api::Req::Devices);
        self.last_dev_poll = Instant::now();
    }

    fn spawn_soloist(&mut self) {
        let (ev_tx, ev_rx) = channel();
        self.pl_rx = ev_rx;
        self.pl_tx = Some(player::start(ev_tx, self.ctx.clone()));
        // После перезапуска Soloist может остаться без активного устройства, и
        // тогда Spotify не отдаёт состояние — нижняя панель выглядит пустой.
        // Забираем роль активного, только если её никто не занял.
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            // Soloist поднимается не мгновенно — пробуем несколько раз.
            // `now --json` может вернуть ошибку, пока устройство не активно,
            // поэтому при любой неудаче всё равно пробуем activate.
            for _ in 0..8 {
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let active = player::ctl_json(&["now", "--json"])
                    .ok()
                    .and_then(|v| v.get("is_active").and_then(|x| x.as_bool()))
                    .unwrap_or(false);
                if active {
                    break;
                }
                match player::ctl(&["activate"]) {
                    Ok(()) => {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        let now_active = player::ctl_json(&["now", "--json"])
                            .ok()
                            .and_then(|v| v.get("is_active").and_then(|x| x.as_bool()))
                            .unwrap_or(false);
                        if now_active {
                            break;
                        }
                    }
                    Err(e) => eprintln!("[soloist] activate: {e}"),
                }
            }
            ctx.request_repaint();
        });
    }

    fn req(&self, r: api::Req) {
        if let Some(tx) = &self.api_tx {
            let _ = tx.send(r);
        }
    }

    fn ctrl(&self, r: api::Req) {
        if let Some(tx) = &self.ctrl_tx {
            let _ = tx.send(r);
        }
    }

    fn sreq(&self, r: api::Req) {
        if let Some(tx) = &self.search_tx {
            let _ = tx.send(r);
        }
    }

    fn mreq(&self, r: api::Req) {
        if let Some(tx) = &self.mix_tx {
            let _ = tx.send(r);
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        let mut s = text.into();
        if s.chars().count() > 52 {
            s = s.chars().take(51).collect::<String>() + "…";
        }
        self.toast = Some((s, Instant::now()));
    }

    fn want_image(&mut self, url: Option<String>) {
        if let Some(url) = url {
            if url.is_empty() || self.requested_images.contains(&url) {
                return;
            }
            if let Some((tries, retry_at)) = self.img_tries.get(&url) {
                if *tries >= 4 || Instant::now() < *retry_at {
                    return;
                }
            }
            self.requested_images.insert(url.clone());
            if let Some(tx) = &self.img_tx {
                let _ = tx.send(api::Req::Image(url));
            }
        }
    }

    /// Текстура обложки по URL. Отмечает её как недавно использованную,
    /// чтобы LRU-кэш не выгрузил то, что прямо сейчас на экране.
    fn tex(&mut self, url: &str) -> Option<&egui::TextureHandle> {
        if !self.textures.contains_key(url) {
            return None;
        }
        self.tex_tick += 1;
        let tick = self.tex_tick;
        self.tex_used.insert(url.to_string(), tick);
        self.textures.get(url)
    }

    /// Кладём обложку в кэш; если текстур стало больше лимита — выгружаем
    /// самые давно не использованные, иначе память растёт без предела.
    fn store_texture(&mut self, url: String, tex: egui::TextureHandle) {
        self.tex_tick += 1;
        let tick = self.tex_tick;
        self.tex_used.insert(url.clone(), tick);
        self.textures.insert(url, tex);
        while self.textures.len() > MAX_TEXTURES {
            let victim = self
                .textures
                .keys()
                .min_by_key(|k| self.tex_used.get(*k).copied().unwrap_or(0))
                .cloned();
            match victim {
                Some(k) => {
                    self.textures.remove(&k);
                    self.tex_used.remove(&k);
                    // Выгруженную обложку можно будет запросить снова.
                    self.requested_images.remove(&k);
                }
                None => break,
            }
        }
    }

    /// Ключ исполнителя для фото-фона витрин.
    fn artist_art_key(t: &api::Track) -> String {
        if let Some(id) = t
            .artist_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!("id:{id}")
        } else {
            let name = t
                .artist_names
                .first()
                .map(|s| s.as_str())
                .unwrap_or_else(|| t.artists.split(',').next().unwrap_or("").trim());
            format!("name:{}", name.to_lowercase())
        }
    }

    /// Просит у API фото исполнителя текущего трека (один раз на ключ).
    fn want_artist_art(&mut self, t: &api::Track) {
        let key = Self::artist_art_key(t);
        if self.artist_art_asked.contains(&key) {
            return;
        }
        let name = t.artist_names.first().cloned().unwrap_or_else(|| {
            t.artists
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        });
        let id = t.artist_id.clone().unwrap_or_default();
        if id.trim().is_empty() && name.trim().is_empty() {
            return;
        }
        self.artist_art_asked.insert(key.clone());
        self.req(api::Req::ArtistImage { key, id, name });
    }

    fn artist_art_url(&self, t: &api::Track) -> Option<String> {
        self.artist_art
            .get(&Self::artist_art_key(t))
            .cloned()
            .flatten()
            .filter(|u| !u.is_empty())
    }

    /// Ключ текстуры для фона витрины по настройкам: обложка альбома,
    /// фото исполнителя или своё изображение из файла. Если фото/файла
    /// ещё нет — временно показывается обложка.
    fn stage_backdrop_key(
        &mut self,
        ctx: &egui::Context,
        t: Option<&api::Track>,
        pref: &BackdropPref,
    ) -> Option<String> {
        let cover = || {
            t.and_then(|t| t.image_big.clone().or_else(|| t.image.clone()))
        };
        match pref.kind {
            BackdropKind::Artist => {
                let t = t?;
                if let Some(u) = self.artist_art_url(t) {
                    self.want_image(Some(u.clone()));
                    return Some(u);
                }
                self.want_artist_art(t);
                let u = cover();
                self.want_image(u.clone());
                u
            }
            BackdropKind::Custom => {
                let path = pref.file.trim();
                if !path.is_empty() {
                    if let Ok(meta) = std::fs::metadata(path) {
                        // В ключ входят размер и время изменения файла: если
                        // картинку заменили на диске, она загрузится заново.
                        let mt = meta
                            .modified()
                            .ok()
                            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        let key = format!("file:{path}:{mt}:{}", meta.len());
                        if self.textures.contains_key(&key) {
                            return Some(key);
                        }
                        if !self.requested_images.contains(&key) {
                            self.requested_images.insert(key.clone());
                            if let Ok(bytes) = std::fs::read(path) {
                                if let Some(tex) = decode_texture(ctx, &key, &bytes) {
                                    self.store_texture(key.clone(), tex);
                                    return Some(key);
                                }
                            }
                        }
                    }
                }
                let u = cover();
                self.want_image(u.clone());
                u
            }
            BackdropKind::Cover => {
                let u = cover();
                self.want_image(u.clone());
                u
            }
            // Тематические фоны рисуются процедурно в `stage_backdrop_opt`.
            BackdropKind::Wood
            | BackdropKind::WoodDark
            | BackdropKind::Board
            | BackdropKind::BoardDark
            | BackdropKind::Sea
            | BackdropKind::SeaSunset => None,
        }
    }

    /// Рисует фон витрины с учётом выбранного в настройках источника.
    /// `None` вместо трека — пустое состояние: своё изображение и
    /// тематический фон показываются и без трека, а обложка/исполнитель —
    /// только когда трек есть.
    fn stage_backdrop_opt(
        &mut self,
        ui: &egui::Ui,
        t: Option<&api::Track>,
        pref: &BackdropPref,
        strength: u8,
        dim: f32,
    ) {
        let dim = dim.clamp(0.0, 1.0);
        if pref.kind.is_theme() {
            let rect = ui.max_rect().expand2(Vec2::new(24.0, 14.0));
            let time = (ui.input(|i| i.time) % 3600.0) as f32;
            paint_theme_backdrop(ui.painter(), rect, pref.kind, time, dim);
            return;
        }
        let ctx = ui.ctx().clone();
        let key = self.stage_backdrop_key(&ctx, t, pref);
        self.hero_backdrop(ui, key.as_deref(), strength, dim);
    }

    fn stage_backdrop(
        &mut self,
        ui: &egui::Ui,
        t: &api::Track,
        pref: &BackdropPref,
        strength: u8,
        dim: f32,
    ) {
        self.stage_backdrop_opt(ui, Some(t), pref, strength, dim);
    }

    /// Перейти на другой экран, запомнив текущий для кнопки «назад».
    fn navigate(&mut self, v: View) {
        // Клик по имени исполнителя на его же странице не должен
        // перезагружать экран и сбрасывать прокрутку.
        if self.view == v && matches!(v, View::Artist(..) | View::Album(..)) {
            return;
        }
        if self.view != v {
            self.history.push(self.view.clone());
            if self.history.len() > 32 {
                self.history.remove(0);
            }
        }
        self.open_view(v);
    }

    fn go_back(&mut self) {
        if let Some(prev) = self.history.pop() {
            self.open_view(prev);
        }
    }

    /// Открыть экран и запустить загрузку его данных.
    fn open_view(&mut self, v: View) {
        let old_view = self.view.clone();
        let target_stage = matches!(&v, View::NowPlaying | View::Poster | View::Waves);
        self.err = None;
        self.loading = true;
        // Данные релиза из звоночка живут только до следующего перехода.
        let pending_release = self.album_release.take();
        match v {
            View::Home => {
                self.view = View::Home;
                self.artist = None;
                self.loading = false;
            }
            View::Search => {
                self.view = View::Search;
                self.artist = None;
                self.loading = false;
            }
            View::Settings => {
                self.view = View::Settings;
                self.artist = None;
                self.loading = false;
                // Список устройств мог устареть — обновим при открытии.
                self.ctrl(api::Req::Devices);
            }
            View::New => {
                self.view = View::New;
                self.artist = None;
                self.loading = false;
            }
            View::NowPlaying | View::Poster | View::Waves => {
                self.view = v;
                self.artist = None;
                self.loading = false;
                // Текст тянем сразу, чтобы экран не ждал вкладку «Текст».
                self.refresh_lyrics();
            }
            View::Liked => {
                self.view = View::Liked;
                self.artist = None;
                if self.liked_loaded {
                    self.tracks = self.liked_tracks.clone();
                    self.loading = false;
                } else {
                    self.tracks = self.liked_tracks.clone();
                    if !self.liked_busy {
                        self.liked_busy = true;
                        self.liked_tracks.clear();
                        self.tracks.clear();
                        self.req(api::Req::Liked);
                    }
                }
            }
            View::Playlist(id, name) => {
                self.view = View::Playlist(id.clone(), name);
                self.artist = None;
                self.pl_search.clear();
                self.tracks.clear();
                self.req(api::Req::PlaylistTracks(id));
            }
            View::Artist(id, name) => {
                self.view = View::Artist(id.clone(), name.clone());
                self.artist = None;
                self.tracks.clear();
                self.req(api::Req::FollowStatus { id: id.clone() });
                self.sreq(api::Req::Artist { id, name });
            }
            View::Album(id, name) => {
                self.album_release = pending_release.filter(|m| {
                    (!m.album_id.is_empty() && m.album_id == id)
                        || (m.album_id.is_empty() && m.name.eq_ignore_ascii_case(&name))
                });
                // Для локального релиза (без id) нужно знать исполнителя,
                // чтобы отфильтровать нужные треки из библиотеки.
                let artist = self
                    .artist
                    .as_ref()
                    .map(|a| a.name.clone())
                    .or_else(|| self.album_release.as_ref().map(|m| m.artist.clone()))
                    .or_else(|| {
                        self.tracks
                            .first()
                            .map(|t| t.artists.split(',').next().unwrap_or("").trim().to_string())
                    })
                    .unwrap_or_default();
                self.view = View::Album(id.clone(), name.clone());
                self.tracks.clear();
                self.sreq(api::Req::Album {
                    id,
                    name,
                    artist,
                });
            }
        }
        // У каждого плейлиста и страницы — своя сортировка: восстанавливаем её.
        let pref = App::sort_key(&self.view).and_then(|k| self.settings.sorts.get(&k).copied());
        (self.sort, self.sort_desc) = pref.unwrap_or((SortMode::Default, false));
        // Переход между витринами («Винил» ↔ «Постер» ↔ «Волны») — плавное
        // проявление нового экрана; смена витрины на обычный раздел — сразу.
        if target_stage && is_stage(&old_view) && old_view != self.view {
            self.stage_anim = 0.0;
        }
    }

    /// Ключ для запоминания сортировки экрана. `None` — экран без списка
    /// треков, ему сортировка не нужна.
    fn sort_key(view: &View) -> Option<String> {
        match view {
            View::Playlist(id, _) => Some(format!("pl:{id}")),
            View::Liked => Some("liked".to_string()),
            View::Album(id, _) if !id.is_empty() => Some(format!("al:{id}")),
            View::Artist(id, _) if !id.is_empty() => Some(format!("ar:{id}")),
            _ => None,
        }
    }

    /// Запомнить нынешнюю сортировку за текущим экраном.
    fn store_sort(&mut self) {
        if let Some(k) = App::sort_key(&self.view) {
            let pref = (self.sort, self.sort_desc);
            if self.settings.sorts.get(&k) != Some(&pref) {
                self.settings.sorts.insert(k, pref);
                self.settings_dirty = Some(Instant::now());
            }
        }
    }

    /// Ответы для страниц исполнителя и релиза. Событие возвращается
    /// обратно, если оно относится к другим экранам.
    fn apply_artist_evt(&mut self, e: api::Evt) -> Option<api::Evt> {
        match e {
            api::Evt::Artist(a) => {
                let same = match &self.view {
                    View::Artist(id, name) => {
                        *id == a.id && (!id.is_empty() || name.eq_ignore_ascii_case(&a.name))
                    }
                    _ => false,
                };
                if same {
                    self.want_image(a.image.clone());
                    for al in &a.albums {
                        self.want_image(al.image.clone());
                    }
                    for t in &a.top {
                        self.want_image(t.image.clone());
                    }
                    self.artist = Some(a);
                    self.loading = false;
                }
                None
            }
            api::Evt::AlbumTracks(id, list) => {
                let same = match &self.view {
                    View::Album(vid, _) => *vid == id,
                    _ => false,
                };
                if same {
                    for t in &list {
                        self.want_image(t.image.clone());
                    }
                    self.tracks = list;
                    self.loading = false;
                }
                None
            }
            other => Some(other),
        }
    }

    /// Если на главной всё ещё локальные «Миксы дня» (или их нет), просим
    /// API-поток собрать настоящие подборки через Soloist.
    fn maybe_harvest_daily(&mut self) {
        if self.daily_harvested {
            return;
        }
        let Some(dev) = self.device_id.clone() else {
            return;
        };
        // Настоящие Daily Mix доступны только через Soloist: у карточек из
        // API нет треков (Spotify не отдаёт их список). Поэтому собираем
        // подборки, если треков ещё нет или показаны локальные заглушки.
        let needs = self.home_sections.is_empty()
            || self
                .home_sections
                .iter()
                .filter(|s| s.title == "Плейлисты дня")
                .any(|s| {
                    s.items.iter().any(|i| {
                        i.pl.id.starts_with("local:") || i.tracks.is_empty()
                    })
                });
        if needs {
            self.daily_harvested = true;
            self.req(api::Req::RealDaily(dev));
        }
    }

    fn pump(&mut self) {
        while let Ok(ev) = self.shell_rx.try_recv() {
            match ev {
                shell::ShellEvent::Show => self.show_window(),
                shell::ShellEvent::Mini => self.toggle_mini(),
                shell::ShellEvent::PlayPause => self.media_toggle_play(),
                shell::ShellEvent::Next => self.skip_track(true),
                shell::ShellEvent::Prev => self.skip_track(false),
                shell::ShellEvent::Exit => {
                    self.quitting = true;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        while let Ok(ev) = self.upd_rx.try_recv() {
            match ev {
                update::Evt::Checked(Ok(update::Check::UpToDate)) => {
                    self.upd_state = UpdState::UpToDate;
                    if self.upd_manual {
                        self.toast(format!(
                            "Установлена последняя версия v{}",
                            update::CURRENT_VERSION
                        ));
                    }
                }
                update::Evt::Checked(Ok(update::Check::Newer(rel))) => {
                    let v = rel.version.clone();
                    self.upd_state = UpdState::Available(rel);
                    self.toast(format!("Доступно обновление v{v}"));
                }
                update::Evt::Checked(Err(e)) => {
                    self.upd_state = UpdState::Failed(e);
                    if self.upd_manual {
                        self.toast("Не удалось проверить обновления");
                    }
                }
                update::Evt::Downloaded(Ok((rel, path))) => {
                    self.upd_state = UpdState::Ready(rel, path);
                    self.toast("Обновление скачано — можно обновляться");
                }
                update::Evt::Downloaded(Err((rel, e))) => {
                    // Даём повторить попытку: возвращаем состояние «доступно».
                    self.upd_state = UpdState::Available(rel);
                    self.toast(format!("Не удалось скачать: {e}"));
                }
            }
        }
        while let Ok(items) = self.queue_rx.try_recv() {
            // Пока в очереди есть локальные правки (перетаскивание,
            // «Играть следующим», «В очередь»), порядок из Soloist не
            // затирает список — иначе перестановка пропадала бы при
            // каждом обновлении.
            if !self.queue_local && self.queue_dragging.is_none() {
                self.queue = items;
            }
            self.queue_loading = false;
        }
        while let Ok(res) = self.auth_rx.try_recv() {
            match res {
                Ok(t) => {
                    *self.tokens.lock().unwrap() = t;
                    self.err = None;
                    self.connect();
                }
                Err(e) => {
                    self.err = Some(e);
                    self.screen = Screen::Login;
                }
            }
        }

        let mut api_evts = Vec::new();
        while let Ok(e) = self.api_rx.try_recv() {
            api_evts.push(e);
        }
        for e in api_evts {
            let Some(e) = self.apply_artist_evt(e) else {
                continue;
            };
            match e {
                api::Evt::Profile(p) => {
                    self.want_image(p.image.clone());
                    self.profile = p;
                }
                api::Evt::Playlists(p) => {
                    for pl in &p {
                        let img = pl.image.clone();
                        self.want_image(img);
                    }
                    // Разворачиваем список в пользовательский порядок (если задан).
                    if !self.settings.order.is_empty() {
                        let mut by_id: HashMap<String, api::Playlist> =
                            p.into_iter().map(|pl| (pl.id.clone(), pl)).collect();
                        let mut out: Vec<api::Playlist> = Vec::new();
                        for id in &self.settings.order {
                            if let Some(pl) = by_id.remove(id) {
                                out.push(pl);
                            }
                        }
                        // Всё, чего не было в сохранённом порядке, — в конец.
                        let mut rest: Vec<(String, api::Playlist)> = by_id.into_iter().collect();
                        rest.sort_by(|a, b| a.0.cmp(&b.0));
                        out.extend(rest.into_iter().map(|(_, pl)| pl));
                        self.playlists = out;
                    } else {
                        self.playlists = p;
                    }
                }
                api::Evt::PlaylistCreated(pl) => {
                    self.want_image(pl.image.clone());
                    if !pl.id.is_empty() && !self.playlists.iter().any(|x| x.id == pl.id) {
                        self.playlists.insert(0, pl.clone());
                    }
                    self.pl_creating = false;
                    self.pl_dialog = false;
                    self.toast("Плейлист создан");
                    if !pl.id.is_empty() {
                        self.navigate(View::Playlist(pl.id, pl.name));
                    }
                }
                api::Evt::PlaylistUpdated(id, name, desc) => {
                    for p in &mut self.playlists {
                        if p.id == id {
                            p.name = name.clone();
                            p.description = desc.clone();
                        }
                    }
                    if let View::Playlist(vid, vname) = &mut self.view {
                        if *vid == id {
                            *vname = name.clone();
                        }
                    }
                    for v in &mut self.history {
                        if let View::Playlist(vid, vname) = v {
                            if *vid == id {
                                *vname = name.clone();
                            }
                        }
                    }
                    self.pl_dialog = false;
                    self.pl_creating = false;
                    self.pl_edit_id = None;
                    self.pl_err = None;
                    self.toast("Сведения о плейлисте обновлены");
                }
                api::Evt::PlaylistDeleted(id) => {
                    self.playlists.retain(|p| p.id != id);
                    self.settings.pinned.retain(|x| x != &id);
                    self.settings.order.retain(|x| x != &id);
                    self.settings_dirty = Some(Instant::now());
                    self.history
                        .retain(|v| !matches!(v, View::Playlist(vid, _) if *vid == id));
                    if matches!(&self.view, View::Playlist(vid, _) if *vid == id) {
                        self.open_view(View::Home);
                    }
                    self.pl_delete = None;
                    self.pl_deleting = false;
                    self.toast("Плейлист удалён");
                }
                api::Evt::PlaylistItemRemoved(id, uri) => {
                    if matches!(&self.view, View::Playlist(vid, _) if *vid == id) {
                        self.tracks.retain(|t| t.uri != uri);
                    }
                    self.toast("Трек убран из плейлиста");
                }
                api::Evt::HomeSections(s) => {
                    for sec in &s {
                        for it in &sec.items {
                            self.want_image(it.pl.image.clone());
                        }
                    }
                    self.home_sections = s;
                    self.maybe_harvest_daily();
                }
                api::Evt::Search(q, t) => {
                    // Ответ на устаревший запрос не должен затирать свежий.
                    if self.view == View::Search && q == self.last_query {
                        self.tracks = t;
                        self.loading = false;
                    }
                }
                api::Evt::Tracks(t) => {
                    if matches!(self.view, View::Playlist(..)) {
                        self.tracks = t;
                    }
                    self.loading = false;
                }
                api::Evt::LikedPage(list, done) => {
                    for t in &list {
                        self.liked.insert(t.uri.clone());
                    }
                    self.liked_tracks.extend(list.clone());
                    if matches!(self.view, View::Liked) {
                        self.tracks.extend(list);
                    }
                    if done {
                        self.liked_loaded = true;
                        self.liked_busy = false;
                        self.loading = false;
                    }
                }
                api::Evt::Likes(list) => {
                    for (id, on) in list {
                        if on {
                            self.liked.insert(id.clone());
                            if !self.liked_tracks.iter().any(|t| t.uri == id) {
                                if let Some(t) = self.now.as_ref().filter(|t| t.uri == id) {
                                    self.liked_tracks.insert(0, t.clone());
                                }
                            }
                        } else {
                            self.liked.remove(&id);
                            self.liked_tracks.retain(|t| t.uri != id);
                        }
                        self.toast(if on {
                            "Добавлено в любимые"
                        } else {
                            "Убрано из любимых"
                        });
                    }
                }
                api::Evt::Image(url, bytes) => {
                    if let Some(tex) = decode_texture(&self.ctx, &url, &bytes) {
                        self.store_texture(url, tex);
                    }
                }
                api::Evt::ArtistImage { key, url } => {
                    if let Some(u) = &url {
                        self.want_image(Some(u.clone()));
                    }
                    self.artist_art.insert(key, url);
                }
                api::Evt::ImageFailed(url) => {
                    // Дадим обложке ещё шанс: сеть может вернуться.
                    self.requested_images.remove(&url);
                    let e = self.img_tries.entry(url).or_insert((0, Instant::now()));
                    e.0 = e.0.saturating_add(1);
                    let wait = Duration::from_secs(15 * e.0 as u64);
                    e.1 = Instant::now() + wait;
                }
                api::Evt::Error(e) => {
                    self.liked_busy = false;
                    self.artist_follow_busy = false;
                    if self.pl_creating {
                        self.pl_creating = false;
                        if self.pl_dialog {
                            self.pl_err = Some(e.clone());
                        }
                    }
                    self.pl_deleting = false;
                    self.err = Some(e);
                }
                api::Evt::ArtistFollowed(id, follow) => {
                    self.on_artist_followed(&id, follow);
                }
                api::Evt::ArtistFollowStatus(id, follow) => {
                    if let Some(a) = &mut self.artist {
                        if a.id == id {
                            a.following = follow;
                        }
                    }
                }
                api::Evt::Toast(s) => self.toast(s),
                api::Evt::NewReleases(list) => {
                    for r in &list {
                        self.want_image(r.image.clone());
                    }
                    self.new_releases = list;
                    self.new_releases_loading = false;
                    self.new_releases_at = Some(Instant::now());
                }
                _ => {}
            }
        }

        let mut ctrl_evts = Vec::new();
        while let Ok(e) = self.ctrl_rx.try_recv() {
            ctrl_evts.push(e);
        }
        for e in ctrl_evts {
            match e {
                api::Evt::Devices(list) => {
                    // после переименования Spotify может ещё отдавать старое имя
                    let ours = list
                        .iter()
                        .find(|d| d.name == player::DEVICE_NAME)
                        .or_else(|| list.iter().find(|d| d.name == "MoyPleer"))
                        .map(|d| d.id.clone());
                    // Устройство, выбранное вручную, не перебиваем, пока оно в списке.
                    let listed = self
                        .device_id
                        .as_ref()
                        .map(|id| list.iter().any(|d| &d.id == id))
                        .unwrap_or(false);
                    if !listed {
                        self.device_id = ours;
                    }
                    self.devices = list;
                    // как только устройство появилось — сразу спрашиваем состояние
                    if self.device_id.is_some() {
                        self.ctrl(api::Req::PlayerState);
                    }
                    self.maybe_harvest_daily();
                }
                api::Evt::Player(Some(s)) => {
                    self.state_pending = false;
                    // Устаревшее состояние (ещё звучит прежний трек), пришедшее
                    // до подтверждения принудительного перехода из локальной
                    // очереди, пропускаем целиком — иначе позиция и длительность
                    // на миг откатывались бы к старому треку.
                    if let Some((forced, at)) = self.queue_force.clone() {
                        let ours = s.track.as_ref().map(|t| t.uri == forced).unwrap_or(false);
                        if ours || at.elapsed() >= Duration::from_secs(6) {
                            self.queue_force = None;
                        } else {
                            continue;
                        }
                    }
                    // Оптимистично показанный следующий трек (в конце
                    // текущего) ждёт подтверждения. Устаревшее состояние
                    // с доигравшим прежним треком пропускаем, чтобы не
                    // откатывать UI назад; тот же трек — подтверждаем;
                    // другой — отменяем оптимистичный показ.
                    let mut confirm_track = false;
                    if let Some((new_uri, prev_uri, at)) = self.pending_confirm.clone() {
                        let got = s.track.as_ref().map(|t| t.uri.as_str());
                        // Прежний трек в первые секунды после оптимистичного
                        // переключения — это, скорее всего, запоздавший ответ
                        // на опрос, отправленный ещё до конца трека (длительность
                        // в Web API длиннее настоящей, поэтому по позиции это
                        // никак не отличить). Пропускаем такие состояния, чтобы
                        // UI не откатывался назад и не дублировал историю.
                        let stale_prev = got == Some(prev_uri.as_str())
                            && at.elapsed() < Duration::from_secs(3);
                        if stale_prev {
                            // Следующий опрос уйдёт сразу: last_poll ещё старый.
                            continue;
                        }
                        match got {
                            Some(u) if u == new_uri => {
                                confirm_track = true;
                                self.pending_confirm = None;
                            }
                            Some(_) => {
                                self.pending_confirm = None;
                            }
                            None => {
                                // Трека пока нет (например, говорит DJ) — ждём,
                                // но не бесконечно.
                                if at.elapsed() >= Duration::from_secs(8) {
                                    self.pending_confirm = None;
                                }
                            }
                        }
                    }
                    self.playing = s.playing;
                    self.playback_ours =
                        s.active_device.is_some() && s.active_device == self.device_id;
                    // Во время речи DJ Spotify иногда отдаёт пустой контекст —
                    // в этом случае не сбрасываем режим, иначе «говорит» пропадёт.
                    if !s.context.is_empty() {
                        self.dj = s.context == api::DJ_CONTEXT;
                    }
                    // DJ говорит: звук идёт, а трека в «item» нет.
                    // Речь бывает короткой (пара секунд), поэтому показываем
                    // подпись сразу и держим ещё немного после её конца.
                    let talking = self.dj
                        && s.playing
                        && (s.item_kind != "track"
                            || matches!(s.playing_type.as_str(), "unknown" | "ad"));
                    if talking {
                        self.dj_talk = true;
                        self.dj_talk_at = Some(Instant::now());
                    } else if let Some(t) = self.dj_talk_at {
                        if t.elapsed() >= Duration::from_millis(2500) {
                            self.dj_talk = false;
                            self.dj_talk_at = None;
                        }
                    }
                    if self.dj {
                        // DJ сам управляет очередью, перемешивание Spotify там запрещено.
                        self.shuffle = ShuffleMode::Off;
                    } else if !self.shuffle.is_smart() {
                        self.shuffle = if s.shuffle {
                            ShuffleMode::On
                        } else {
                            ShuffleMode::Off
                        };
                    }
                    // Пока тянут ползунок или сразу после перемотки, Spotify
                    // ещё отдаёт старую позицию — не даём ей отбросить трек назад.
                    let frozen = self.seeking
                        || self
                            .seek_until
                            .map(|t| Instant::now() < t)
                            .unwrap_or(false)
                        || self.dj_talk;
                    if !frozen {
                        self.pos = s.progress_ms;
                        self.pos_at = Instant::now();
                    }
                    if s.duration_ms > 0 && !self.dj_talk {
                        self.dur = s.duration_ms;
                    }
                    if let Some(v) = s.volume {
                        let held = self
                            .vol_hold
                            .map(|t| Instant::now() < t)
                            .unwrap_or(false);
                        if !held {
                            self.volume = v;
                        }
                    }
                    if let Some(t) = s.track {
                        let changed =
                            self.now.as_ref().map(|n| n.uri != t.uri).unwrap_or(true);
                        let mut forced = false;
                        if changed || confirm_track {
                            // Очередь Soloist могла измениться — перечитаем
                            // её пораньше, чтобы предзагрузка не отстала.
                            self.upcoming_at = Instant::now() - Duration::from_secs(60);
                            // «Очистить очередь»: Spotify сам удалять из очереди
                            // не умеет, поэтому когда текущий трек доиграл и
                            // переключился следующий — сразу ставим паузу.
                            if self.queue_stop {
                                self.queue_stop = false;
                                self.queue_local = false;
                                self.queue.clear();
                                if let Some(d) = self.device_id.clone() {
                                    self.ctrl(api::Req::Pause(d));
                                }
                                self.playing = false;
                                self.toast("Очередь очищена — воспроизведение остановлено");
                            }
                            self.want_image(t.image_big.clone());
                            self.heard.push_back(t.uri.clone());
                            while self.heard.len() > 60 {
                                self.heard.pop_front();
                            }
                            self.push_recent(&t);
                            self.smart_mark = self.smart_mark.saturating_add(1);
                            self.maybe_smart_pick(&t);
                            // Локальная очередь: если следующий трек совпал
                            // с её началом — убираем его; если Spotify
                            // переключил на другой — запускаем свой.
                            if !self.dj && self.queue_local {
                                if self
                                    .queue
                                    .first()
                                    .map(|q| q.uri == t.uri)
                                    .unwrap_or(false)
                                {
                                    self.queue.remove(0);
                                    if self.queue.is_empty() {
                                        self.queue_local = false;
                                    }
                                } else if !self.queue.is_empty() {
                                    forced = self.force_queue_front();
                                }
                            }
                            if !forced
                                && self.queue_open
                                && self.panel == PanelTab::Queue
                            {
                                self.refresh_queue();
                            }
                        }
                        if !forced {
                            self.now = Some(t);
                        }
                    }
                }
                api::Evt::Player(None) => {
                    self.state_pending = false;
                    self.playing = false;
                    self.pending_confirm = None;
                }
                api::Evt::Error(e) => {
                    // Ошибка автоматического опроса по дневной квоте — не повод
                    // показывать баннер: он будет всплывать каждые пару секунд.
                    let was_poll = self.state_pending;
                    self.state_pending = false;
                    // Неудачная загрузка не должна блокировать повторные попытки.
                    self.liked_busy = false;
                    self.artist_follow_busy = false;
                    self.loading = false;
                    if was_poll {
                        // Опрос состояния — фоновая вещь: сетевые сбои и 404
                        // (устройство неактивно) не должны висеть баннером.
                        eprintln!("[api] опрос: {e}");
                    } else if self.err.as_deref() != Some(e.as_str()) {
                        self.err = Some(e);
                    }
                }
                api::Evt::Queued(t) => {
                    self.toast(format!("В очередь: {} — {}", t.name, t.artists));
                }
                api::Evt::Toast(s) => self.toast(s),
                _ => {}
            }
        }

        let mut search_evts = Vec::new();
        while let Ok(e) = self.search_rx.try_recv() {
            search_evts.push(e);
        }
        for e in search_evts {
            let Some(e) = self.apply_artist_evt(e) else {
                continue;
            };
            match e {
                api::Evt::Search(q, t) => {
                    if self.view == View::Search && q == self.last_query {
                        self.tracks = t;
                        self.loading = false;
                    }
                }
                api::Evt::ArtistFollowed(id, follow) => {
                    self.on_artist_followed(&id, follow);
                }
                api::Evt::Error(e) => {
                    self.loading = false;
                    self.artist_follow_busy = false;
                    if self.pl_creating {
                        self.pl_creating = false;
                        self.pl_err = Some(e.clone());
                    }
                    self.err = Some(e);
                }
                _ => {}
            }
        }

        // Умный шафл: похожие треки приходят из отдельного потока.
        let mut mix_evts = Vec::new();
        while let Ok(e) = self.mix_rx.try_recv() {
            mix_evts.push(e);
        }
        for e in mix_evts {
            match e {
                api::Evt::Queued(t) => {
                    self.heard.push_back(t.uri.clone());
                    self.toast(format!("В очередь: {} — {}", t.name, t.artists));
                }
                api::Evt::Lyrics(l) => {
                    self.lyrics_loading = false;
                    let cur = self
                        .now
                        .as_ref()
                        .map(|t| t.uri.clone())
                        .unwrap_or_default();
                    if l.uri == cur || !l.lines.is_empty() {
                        self.lyrics_cur = None;
                        self.lyr_scroll = 0.0;
                        self.lyr_free = false;
                        self.lyrics = Some(l);
                    }
                }
                // Ошибки умного шафла не должны перекрывать плеер — только в лог.
                api::Evt::Error(e) => {
                    self.lyrics_loading = false;
                    self.recent_loading = false;
                    eprintln!("[smart] {e}");
                }
                _ => {}
            }
        }

        // DJ-чат: ответы Spotify на запросы из чата.
        let mut dj_evts = Vec::new();
        while let Ok(e) = self.dj_rx.try_recv() {
            dj_evts.push(e);
        }
        for e in dj_evts {
            self.on_dj_evt(e);
        }
        // Голосовой ввод: статусы, распознанный текст и ошибки.
        let mut voice_evts = Vec::new();
        while let Ok(e) = self.voice_rx.try_recv() {
            voice_evts.push(e);
        }
        for e in voice_evts {
            self.on_voice_evt(e);
        }
        self.dj_check_pending();

        let mut pl_evts = Vec::new();
        while let Ok(e) = self.pl_rx.try_recv() {
            pl_evts.push(e);
        }
        for e in pl_evts {
            match e {
                player::Evt::Started => self.err = None,
                player::Evt::NeedKey => {
                    self.screen = Screen::SoloistKey;
                }
                player::Evt::Error(e) => {
                    self.err = Some(e);
                }
            }
        }
        // Предзагрузка следующего трека: очередь Soloist читаем в фоне
        // (без Web API), обложку тянем заранее, а когда текущий трек
        // доиграл — сразу показываем следующий, не дожидаясь опроса.
        while let Ok((list, real)) = self.upcoming_rx.try_recv() {
            self.upcoming_pending = false;
            self.upcoming = list;
            self.real_dur = real;
        }
        if self.playing && self.upcoming_at.elapsed() >= Duration::from_secs(3) {
            self.refresh_upcoming();
        }
        self.maybe_roll_next();
        self.sync_prefetch();
        self.sync_discord();
    }

    /// Кандидат на следующий трек: начало локальной очереди (если она
    /// активна и не DJ), иначе ближайший трек из очереди Soloist.
    fn next_candidate(&self) -> Option<api::Track> {
        let cur = self.now.as_ref().map(|t| t.uri.as_str());
        if !self.dj && self.queue_local {
            if let Some(t) = self.queue.iter().find(|q| Some(q.uri.as_str()) != cur) {
                return Some(t.clone());
            }
        }
        self.upcoming
            .iter()
            .find(|q| Some(q.uri.as_str()) != cur)
            .cloned()
    }

    /// Запросить у Soloist ближайшие треки очереди (в фоне, без Web API).
    fn refresh_upcoming(&mut self) {
        if self.upcoming_pending {
            return;
        }
        self.upcoming_pending = true;
        self.upcoming_at = Instant::now();
        let tx = self.upcoming_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let list: Vec<api::Track> = player::queue_upcoming(3)
                .unwrap_or_default()
                .into_iter()
                .map(Self::track_from_queue_item)
                .collect();
            let real = player::now_playback();
            let _ = tx.send((list, real));
            ctx.request_repaint();
        });
    }

    /// Длительность текущего трека для расчёта его конца: настоящая
    /// длительность воспроизведения из Soloist, если она уже известна для
    /// этого трека, иначе длительность из Web API.
    fn play_dur(&self) -> u32 {
        if let Some((uri, ms)) = &self.real_dur {
            if self.now.as_ref().map(|t| &t.uri) == Some(uri) && *ms > 0 {
                return *ms;
            }
        }
        self.dur
    }

    /// Заранее загрузить обложку следующего трека: к концу текущего она
    /// уже лежит в кэше текстур и рисуется без ожидания сети.
    fn sync_prefetch(&mut self) {
        if let Some(t) = self.next_candidate() {
            self.want_image(t.image_big.clone());
            self.want_image(t.image.clone());
        }
    }

    /// Текущий трек доиграл, а следующий уже известен — показываем его
    /// сразу (позиция с нуля, обложка из кэша), пока Spotify не пришлёт
    /// подтверждение. Побочные эффекты смены трека (история, «недавно»,
    /// локальная очередь, умное перемешивание) выполнит Evt::Player.
    fn maybe_roll_next(&mut self) {
        let dur = self.play_dur() as u64;
        if !self.playing
            || self.dj
            || self.seeking
            || self.dj_talk
            || !self.playback_ours
            || dur == 0
            || self.pending_confirm.is_some()
            || self.queue_force.is_some()
        {
            return;
        }
        if self
            .seek_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
        {
            return;
        }
        let Some(cur) = self.now.clone() else {
            return;
        };
        let elapsed = self.pos as u64 + self.pos_at.elapsed().as_millis() as u64;
        if elapsed < dur {
            return;
        }
        let Some(next) = self.next_candidate() else {
            return;
        };
        if next.uri == cur.uri || next.duration_ms == 0 {
            return;
        }
        self.now = Some(next.clone());
        self.dur = next.duration_ms.max(1);
        self.pos = 0;
        self.pos_at = Instant::now();
        self.pending_confirm = Some((next.uri.clone(), cur.uri, Instant::now()));
        self.want_image(next.image_big.clone());
        self.upcoming_at = Instant::now() - Duration::from_secs(60);
        self.poll_soon();
    }

    /// Синхронизировать Discord Rich Presence с текущим треком и настройками.
    /// Статус уходит в фоновый поток только когда что-то действительно
    /// изменилось (трек, пауза/воспроизведение, настройка или Application ID).
    fn sync_discord(&mut self) {
        let enabled = self.settings.discord_rpc
            && !self.settings.discord_client_id.trim().is_empty();
        let (uri, playing, title, artists, album, image, dur, pos) = match &self.now {
            Some(t) => {
                let dur = if self.dur > 0 { self.dur } else { t.duration_ms };
                (
                    t.uri.clone(),
                    self.playing,
                    t.name.clone(),
                    t.artists.clone(),
                    t.album.clone(),
                    t.image_big.clone().or_else(|| t.image.clone()),
                    dur,
                    self.shown_pos(),
                )
            }
            None => (
                String::new(),
                false,
                String::new(),
                String::new(),
                String::new(),
                None,
                0,
                0,
            ),
        };
        let pos_bucket = if playing { pos / 15_000 } else { 0 };
        let sig = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            enabled,
            self.settings.discord_client_id.trim(),
            uri,
            playing,
            dur,
            pos_bucket,
            image.as_deref().unwrap_or("")
        );
        if sig == self.discord_sig {
            return;
        }
        self.discord_sig = sig;
        let cmd = if !enabled || uri.is_empty() {
            discord::Cmd::Update(None)
        } else {
            discord::Cmd::Update(Some(discord::Presence::new(
                &self.settings.discord_client_id,
                &title,
                &artists,
                &album,
                image.as_deref(),
                dur,
                pos,
                playing,
            )))
        };
        let _ = self.discord_tx.send(cmd);
    }

    /// Умное перемешивание: раз в несколько треков подмешиваем в очередь
    /// похожий трек — по жанру исполнителя или другую песню того же автора.
    fn maybe_smart_pick(&mut self, t: &api::Track) {
        if !self.shuffle.is_smart() || self.dj || !self.playback_ours {
            return;
        }
        if self.smart_mark < 3 || self.last_pick.elapsed() < Duration::from_secs(20) {
            return;
        }
        let Some(device) = self.device_id.clone() else {
            return;
        };
        let artist = t
            .artists
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if artist.is_empty() {
            return;
        }
        self.smart_mark = 0;
        self.last_pick = Instant::now();
        self.mreq(api::Req::Similar {
            device,
            artist,
            current: t.uri.clone(),
            heard: self.heard.iter().cloned().collect(),
        });
    }

    fn start_dj(&mut self) {
        if self.dj {
            self.toast("DJ уже играет");
            return;
        }
        let Some(device) = self.cmd_device() else {
            return;
        };
        self.shuffle = ShuffleMode::Off;
        self.smart_mark = 0;
        self.queue_local = false;
        self.queue_force = None;
        self.pending_confirm = None;
        self.queue_dragging = None;
        self.dj = true;
        self.ctrl(api::Req::Dj(device));
        self.poll_soon();
        self.toast("DJ включён — Spotify подбирает треки сам");
    }

    // ======================= DJ-чат =======================

    /// Добавить сообщение DJ в историю чата.
    fn dj_say(&mut self, text: impl Into<String>) {
        self.dj_msgs.push(DjMsg {
            user: false,
            text: text.into(),
        });
        self.ctx.request_repaint();
    }

    /// Отправить запрос в DJ-поток Spotify.
    fn dj_send(&self, r: api::Req) {
        if let Some(tx) = &self.dj_tx {
            let _ = tx.send(r);
        }
    }

    /// Открыть чат с DJ. Если открыли из мини-плеера, показываем главное окно:
    /// чат рисуется поверх него.
    fn open_dj_chat(&mut self, from_mini: bool) {
        self.dj_chat = true;
        self.dj_focus = true;
        self.dj_input.clear();
        if self.dj_msgs.is_empty() {
            self.dj_msgs.push(DjMsg {
                user: false,
                text: "Привет! Я DJ. Напиши или скажи голосом, что включить — например, «включи Кино» или «поставь что-нибудь для тренировки». Скажи «помощь», и я покажу всё, что умею.".into(),
            });
        }
        if from_mini {
            self.show_window();
        }
        self.ctx.request_repaint();
    }

    fn close_dj_chat(&mut self) {
        self.dj_chat = false;
        self.dj_focus = false;
        if self.voice_recording {
            self.voice_stop.store(true, Ordering::Relaxed);
        }
        self.ctx.request_repaint();
    }

    /// Отправить текст из поля ввода чата (или распознанную голосом фразу).
    fn dj_submit_text(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.dj_msgs.push(DjMsg {
            user: true,
            text: text.clone(),
        });
        self.dj_input.clear();
        self.dj_focus = true;
        self.dj_apply_text(&text);
        self.ctx.request_repaint();
    }

    /// Нажатие на микрофон: первый раз — начать запись, второй — закончить
    /// и отправить распознанное в чат.
    fn dj_mic_click(&mut self) {
        if self.voice_busy {
            if self.voice_recording {
                self.voice_stop.store(true, Ordering::Relaxed);
                self.voice_recording = false;
                self.voice_status = Some("Распознаю речь…".into());
                self.ctx.request_repaint();
            }
            return;
        }
        self.voice_busy = true;
        self.voice_recording = false;
        self.voice_status = Some("Готовлю микрофон…".into());
        self.voice_stop = Arc::new(AtomicBool::new(false));
        dj::start_voice(self.voice_tx.clone(), self.voice_stop.clone());
        self.ctx.request_repaint();
    }

    /// Ответ Spotify-потока на запрос из чата.
    fn on_dj_evt(&mut self, e: api::Evt) {
        match e {
            api::Evt::Search(q, tracks) => {
                let Some((kind, want, _)) = self.dj_pending.clone() else {
                    return;
                };
                if want != q {
                    return;
                }
                match kind {
                    DjPending::Play => {
                        self.dj_pending = None;
                        if let Some(t) = tracks.first() {
                            let (name, artists) = (t.name.clone(), t.artists.clone());
                            self.play_from(tracks, 0);
                            self.dj_say(format!("Включаю: {name} — {artists}"));
                        } else {
                            self.dj_say(format!(
                                "Ничего не нашёл по запросу «{q}». Попробуй назвать иначе."
                            ));
                        }
                    }
                    DjPending::QueueSearch => {
                        if let Some(t) = tracks.into_iter().next() {
                            let Some(device) = self.cmd_device() else {
                                self.dj_pending = None;
                                self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                                return;
                            };
                            self.dj_pending =
                                Some((DjPending::Queue, String::new(), Instant::now()));
                            self.dj_send(api::Req::QueueTrack { track: t, device });
                        } else {
                            self.dj_pending = None;
                            self.dj_say(format!(
                                "Ничего не нашёл по запросу «{q}» — нечего добавить в очередь."
                            ));
                        }
                    }
                    _ => {}
                }
            }
            api::Evt::Queued(t) => {
                let Some((kind, _, _)) = self.dj_pending.clone() else {
                    return;
                };
                match kind {
                    DjPending::Queue => {
                        self.dj_pending = None;
                        self.dj_say(format!("Добавил в очередь: {} — {}", t.name, t.artists));
                    }
                    DjPending::Similar => {
                        self.dj_pending = None;
                        self.dj_say(format!(
                            "Добавил похожий трек в очередь: {} — {}",
                            t.name, t.artists
                        ));
                    }
                    _ => {}
                }
            }
            api::Evt::Error(e) => {
                if self.dj_pending.take().is_some() {
                    self.dj_say(format!("Не получилось: {e}"));
                }
            }
            _ => {}
        }
    }

    /// События голосового ввода: статусы, распознанный текст, ошибки.
    fn on_voice_evt(&mut self, e: dj::VoiceEvt) {
        match e {
            dj::VoiceEvt::Status(s) => {
                self.voice_status = Some(s);
            }
            dj::VoiceEvt::Recording => {
                self.voice_recording = true;
                self.voice_status = Some("Слушаю… говори, я запишу".into());
            }
            dj::VoiceEvt::Transcribing => {
                self.voice_recording = false;
                self.voice_status = Some("Распознаю речь…".into());
            }
            dj::VoiceEvt::Text(t) => {
                self.voice_status = None;
                if self.dj_chat {
                    self.dj_submit_text(t);
                }
            }
            dj::VoiceEvt::Error(e) => {
                self.voice_status = None;
                if self.dj_chat {
                    self.dj_say(e);
                }
            }
            dj::VoiceEvt::Done => {
                self.voice_busy = false;
                self.voice_recording = false;
                self.voice_status = None;
            }
        }
        self.ctx.request_repaint();
    }

    /// Если Spotify слишком долго не отвечает на запрос из чата — сообщаем.
    fn dj_check_pending(&mut self) {
        let Some((kind, _, at)) = self.dj_pending.clone() else {
            return;
        };
        if at.elapsed() < DJ_PENDING_TIMEOUT {
            return;
        }
        self.dj_pending = None;
        match kind {
            DjPending::Play | DjPending::QueueSearch | DjPending::Queue => {
                self.dj_say("Spotify долго не отвечает. Попробуй повторить запрос чуть позже.");
            }
            DjPending::Similar => {
                self.dj_say("Не нашёл похожий трек. Попробуй назвать исполнителя или включи умное перемешивание.");
            }
        }
    }

    /// Выполнить разобранную просьбу из чата.
    fn dj_apply_text(&mut self, text: &str) {
        if let Some(dj::Intent::Queue(q)) = dj::parse_queue(text) {
            if self.cmd_device().is_none() {
                self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                return;
            }
            self.dj_pending = Some((DjPending::QueueSearch, q.clone(), Instant::now()));
            self.dj_send(api::Req::Search(q.clone()));
            self.dj_say(format!("Ищу: «{q}»…"));
            return;
        }
        match dj::parse(text) {
            dj::Intent::Play(q) => {
                if self.cmd_device().is_none() {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                    return;
                }
                self.dj_pending = Some((DjPending::Play, q.clone(), Instant::now()));
                self.dj_send(api::Req::Search(q.clone()));
                self.dj_say(format!("Ищу: «{q}»…"));
            }
            dj::Intent::Queue(q) => {
                if self.cmd_device().is_none() {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                    return;
                }
                self.dj_pending = Some((DjPending::QueueSearch, q.clone(), Instant::now()));
                self.dj_send(api::Req::Search(q.clone()));
                self.dj_say(format!("Ищу: «{q}»…"));
            }
            dj::Intent::Like => self.dj_like(true),
            dj::Intent::Unlike => self.dj_like(false),
            dj::Intent::Pause => {
                if !self.playing {
                    self.dj_say("Уже на паузе.");
                } else if let Some(d) = self.cmd_device() {
                    self.ctrl(api::Req::Pause(d));
                    self.playing = false;
                    self.pos_at = Instant::now();
                    self.poll_soon();
                    self.dj_say("Ставлю на паузу.");
                } else {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                }
            }
            dj::Intent::Resume => {
                if self.playing {
                    self.dj_say("Музыка уже играет.");
                } else if let Some(d) = self.cmd_device() {
                    self.ctrl(api::Req::Resume(d));
                    self.playing = true;
                    self.pos_at = Instant::now();
                    self.poll_soon();
                    self.dj_say("Продолжаю.");
                } else {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                }
            }
            dj::Intent::Next => {
                if self.cmd_device().is_some() {
                    self.skip_track(true);
                    self.dj_say("Включаю следующий трек.");
                } else {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                }
            }
            dj::Intent::Prev => {
                if self.cmd_device().is_some() {
                    self.skip_track(false);
                    self.dj_say("Возвращаю предыдущий трек.");
                } else {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                }
            }
            dj::Intent::SetVolume(n) => {
                let n = n.min(100);
                self.set_volume(n);
                self.dj_say(format!("Громкость: {n}%."));
            }
            dj::Intent::VolumeUp => {
                let v = (self.volume as u16 + 8).min(100) as u8;
                self.set_volume(v);
                self.dj_say(format!("Делаю громче: {v}%."));
            }
            dj::Intent::VolumeDown => {
                let v = self.volume.saturating_sub(8);
                self.set_volume(v);
                self.dj_say(format!("Делаю тише: {v}%."));
            }
            dj::Intent::ShuffleOn => self.dj_set_shuffle(ShuffleMode::On),
            dj::Intent::ShuffleOff => self.dj_set_shuffle(ShuffleMode::Off),
            dj::Intent::SmartShuffle => self.dj_set_shuffle(ShuffleMode::Smart),
            dj::Intent::Similar => {
                let Some(t) = self.now.clone() else {
                    self.dj_say("Сейчас ничего не играет — не от чего искать похожее.");
                    return;
                };
                let Some(device) = self.cmd_device() else {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                    return;
                };
                let artist = t
                    .artists
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                self.smart_mark = 0;
                self.last_pick = Instant::now();
                self.dj_pending = Some((DjPending::Similar, String::new(), Instant::now()));
                self.dj_send(api::Req::Similar {
                    device,
                    artist,
                    current: t.uri.clone(),
                    heard: self.heard.iter().cloned().collect(),
                });
                self.dj_say("Ищу похожий трек…");
            }
            dj::Intent::Dj => {
                if self.dj {
                    self.dj_say("Spotify DJ уже играет.");
                } else if self.cmd_device().is_some() {
                    self.start_dj();
                    self.dj_say("Включаю Spotify DJ — он сам подбирает треки и делает переходы.");
                } else {
                    self.dj_say("Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite».");
                }
            }
            dj::Intent::WhatPlaying => {
                let msg = match &self.now {
                    Some(t) => format!(
                        "Сейчас {}: {} — {} (альбом «{}»).",
                        if self.playing { "играет" } else { "на паузе" },
                        t.name,
                        t.artists,
                        t.album
                    ),
                    None => "Сейчас ничего не играет. Скажи, что включить, — например, «включи Кино».".into(),
                };
                self.dj_say(msg);
            }
            dj::Intent::Help => self.dj_say(
                "Я понимаю обычные фразы — их можно написать или сказать голосом:\n\
                 • «включи Кино», «поставь что-нибудь весёлое», «включи джаз»\n\
                 • «добавь в очередь Мельницу»\n\
                 • «пауза», «продолжи», «следующий», «предыдущий»\n\
                 • «громкость 40», «громче», «тише», «выключи звук»\n\
                 • «перемешай», «умное перемешивание», «выключи шафл»\n\
                 • «включи похожее», «включи диджея»\n\
                 • «мне нравится», «убери из любимых»\n\
                 • «что играет»",
            ),
            dj::Intent::Greeting => {
                self.dj_say("Привет! Скажи, что включить, или спроси «что играет».");
            }
            dj::Intent::Thanks => self.dj_say("Пожалуйста! Обращайся."),
        }
    }

    /// Поставить или снять лайк с текущего трека по просьбе из чата.
    fn dj_like(&mut self, like: bool) {
        let Some(t) = self.now.clone() else {
            self.dj_say("Сейчас ничего не играет — нечего добавлять в любимые.");
            return;
        };
        if self.liked.contains(&t.uri) == like {
            if like {
                self.dj_say(format!("«{}» уже в любимых.", t.name));
            } else {
                self.dj_say(format!("«{}» и так не в любимых.", t.name));
            }
            return;
        }
        self.req(api::Req::ToggleLike(t.uri.clone(), like));
        if like {
            self.dj_say(format!("Добавил в любимые: {} — {}", t.name, t.artists));
        } else {
            self.dj_say(format!("Убрал из любимых: {} — {}", t.name, t.artists));
        }
    }

    /// Включить конкретный режим перемешивания по просьбе из чата.
    fn dj_set_shuffle(&mut self, mode: ShuffleMode) {
        if self.dj {
            self.dj_say("В режиме Spotify DJ очередь подбирает сам Spotify — перемешивание недоступно.");
            return;
        }
        if self.shuffle == mode {
            self.dj_say(match mode {
                ShuffleMode::Off => "Перемешивание уже выключено.",
                ShuffleMode::On => "Обычное перемешивание уже включено.",
                ShuffleMode::Smart => "Умное перемешивание уже включено.",
            });
            return;
        }
        self.shuffle = mode;
        self.smart_mark = 0;
        if self.playback_ours {
            if let Some(d) = self.cmd_device() {
                self.ctrl(api::Req::Shuffle(d, mode.is_on()));
                self.poll_soon();
            }
        }
        self.dj_say(match mode {
            ShuffleMode::Off => "Выключил перемешивание.",
            ShuffleMode::On => "Включил обычное перемешивание.",
            ShuffleMode::Smart => {
                "Включил умное перемешивание — в очередь будут подмешиваться похожие треки."
            }
        });
    }

    /// Кнопка DJ: короткий клик включает Spotify DJ, долгое нажатие
    /// открывает чат с DJ. `from_mini` — кнопка в мини-плеере.
    fn dj_button(&mut self, resp: &egui::Response, from_mini: bool) {
        let down = resp.is_pointer_button_down_on();
        if down {
            let pressed_now = self.ctx.input(|i| i.pointer.primary_pressed());
            if pressed_now || self.dj_press_at.is_none() {
                self.dj_press_at = Some(Instant::now());
                self.dj_press_used = false;
            }
            if !self.dj_press_used {
                let long = self
                    .dj_press_at
                    .map(|t| t.elapsed() >= DJ_LONG_PRESS)
                    .unwrap_or(false);
                if long {
                    self.dj_press_used = true;
                    self.open_dj_chat(from_mini);
                } else {
                    self.ctx.request_repaint_after(Duration::from_millis(25));
                }
            }
        } else {
            self.dj_press_at = None;
            let used = std::mem::take(&mut self.dj_press_used);
            if resp.clicked() && !used {
                self.start_dj();
            }
        }
    }

    /// Треки текущего списка в выбранном порядке.
    /// Исходный `tracks` не меняем: «По умолчанию» всегда возвращает порядок Spotify.
    fn sorted_list(&self) -> Vec<api::Track> {
        // Скрытые «18+» треки и фильтр внутри плейлиста.
        let q = self.pl_search.trim().to_lowercase();
        let mut list: Vec<api::Track> = self
            .tracks
            .iter()
            .filter(|t| self.settings.explicit || !t.explicit)
            .filter(|t| self.track_matches(t, &q))
            .cloned()
            .collect();
        if self.sort == SortMode::Default {
            return list;
        }
        if self.sort == SortMode::Duration {
            list.sort_by_key(|t| t.duration_ms);
        } else {
            let field = |t: &api::Track| match self.sort {
                SortMode::Title => t.name.to_lowercase(),
                SortMode::Artist => t.artists.to_lowercase(),
                SortMode::Album => t.album.to_lowercase(),
                _ => String::new(),
            };
            list.sort_by(|a, b| {
                field(a)
                    .cmp(&field(b))
                    // при равных значениях — по названию, чтобы порядок был предсказуем
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        if self.sort_desc {
            list.reverse();
        }
        list
    }

    /// Подходит ли трек под строку поиска внутри плейлиста.
    fn track_matches(&self, t: &api::Track, q: &str) -> bool {
        q.is_empty()
            || t.name.to_lowercase().contains(q)
            || t.artists.to_lowercase().contains(q)
            || t.album.to_lowercase().contains(q)
    }

    fn play_from(&mut self, list: Vec<api::Track>, index: usize) {
        if list.is_empty() {
            return;
        }
        let Some(device) = self.device_id.clone() else {
            self.err = Some(
                "Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite»".into(),
            );
            return;
        };
        self.dj = false;
        self.smart_mark = 0;
        let t = list[index].clone();
        // Новый список — это новая очередь: локальные правки прежней
        // (перетаскивание, «Играть следующим») больше не действуют.
        self.queue.clear();
        self.queue_local = false;
        self.queue_force = None;
        self.pending_confirm = None;
        self.queue_dragging = None;
        self.queue_stop = false;
        self.upcoming_at = Instant::now() - Duration::from_secs(60);
        self.dur = t.duration_ms;
        self.want_image(t.image_big.clone());
        self.now = Some(t.clone());
        self.pos = 0;
        self.pos_at = Instant::now();
        self.playing = true;
        self.playing_list = list.clone();

        // Для плейлиста и «Любимых» играем контекст целиком — так работают
        // автопереход и следующая/предыдущая без ограничения в 100 треков.
        // Но если список отсортирован вручную, порядок задаём явным набором
        // URI, иначе «дальше» пошло бы в исходном порядке Spotify.
        let context = if self.sort == SortMode::Default {
            match &self.view {
                // «local» — наши собственные подборки: у них нет адреса в
                // Spotify, поэтому играем явным списком треков.
                View::Playlist(id, _) if id != "local" => {
                    Some(format!("spotify:playlist:{id}"))
                }
                // Контекст исполнителя/релиза — чтобы играли все треки и
                // автопереход работал. Локальные (без id) играем списком.
                View::Artist(id, _) if !id.is_empty() => Some(format!("spotify:artist:{id}")),
                View::Album(id, _) if !id.is_empty() => Some(format!("spotify:album:{id}")),
                // Новый адрес `spotify:collection:tracks` Spotify отклоняет (403),
                // а старый формат коллекции пользователя резолвится в «Liked Songs».
                View::Liked if !self.profile.id.is_empty() => {
                    Some(format!("spotify:user:{}:collection", self.profile.id))
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(ctx_uri) = context {
            self.ctrl(api::Req::Play {
                device: device.clone(),
                uris: None,
                context: Some(ctx_uri),
                offset_pos: None,
                offset_uri: Some(t.uri),
            });
            if self.shuffle.is_on() {
                self.ctrl(api::Req::Shuffle(device, true));
            } else {
                self.ctrl(api::Req::Shuffle(device, false));
            }
            self.poll_soon();
            return;
        }
        // Поиск и прочие списки — обычный набор URI (до 100 за раз).
        let all: Vec<String> = list.iter().map(|t| t.uri.clone()).collect();
        let (uris, offset_pos) = if all.len() <= 100 {
            (all, Some(index))
        } else {
            let end = (index + 100).min(all.len());
            (all[index..end].to_vec(), Some(0))
        };
        self.ctrl(api::Req::Play {
            device: device.clone(),
            uris: Some(uris),
            context: None,
            offset_pos,
            offset_uri: None,
        });
        if self.shuffle.is_on() {
            self.ctrl(api::Req::Shuffle(device, true));
        } else {
            self.ctrl(api::Req::Shuffle(device, false));
        }
        self.poll_soon();
    }

    // ================= экран входа =================
    fn login_ui(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bg()))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.20);
                    let (brand, _) = ui.allocate_exact_size(Vec2::splat(88.0), Sense::hover());
                    paint_brand(ui.painter(), brand.shrink(4.0), false);
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("spotylite")
                            .size(44.0)
                            .strong()
                            .color(txt()),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Нативный клиент Spotify · Rust + Spotify Soloist")
                            .size(15.0)
                            .color(muted()),
                    );
                    ui.add_space(34.0);
                    let btn = egui::Button::new(
                        RichText::new("  Войти через Spotify  ")
                            .size(17.0)
                            .strong()
                            .color(on_accent()),
                    )
                    .fill(accent())
                    .min_size(Vec2::new(280.0, 48.0));
                    if ui.add(btn).clicked() {
                        self.err = None;
                        self.screen = Screen::LoggingIn;
                        let tx = self.auth_tx.clone();
                        std::thread::spawn(move || {
                            let _ = tx.send(oauth::login());
                        });
                    }
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new(format!(
                            "Redirect URI в Spotify Dashboard должен быть: {}",
                            oauth::REDIRECT
                        ))
                        .size(12.0)
                        .color(muted()),
                    );
                    if let Some(e) = &self.err {
                        ui.add_space(22.0);
                        ui.label(RichText::new(e).size(13.0).color(danger_col()));
                    }
                });
            });
    }

    fn logging_ui(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bg()))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.3);
                    ui.spinner();
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("Ждём подтверждения в браузере…")
                            .size(18.0)
                            .color(txt()),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Разреши доступ к аккаунту — окно откроется само")
                            .size(13.0)
                            .color(muted()),
                    );
                    if let Some(e) = &self.err {
                        ui.add_space(20.0);
                        ui.label(RichText::new(e).size(13.0).color(danger_col()));
                        ui.add_space(12.0);
                        if ui.button("Попробовать снова").clicked() {
                            self.err = None;
                            self.screen = Screen::Login;
                        }
                    }
                });
            });
    }

    /// Первый запуск звука: нужен ключ Spotify Soloist с сайта разработчика.
    fn soloist_key_ui(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bg()))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.14);
                    ui.label(RichText::new("Включим звук").size(34.0).strong().color(txt()));
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(
                            "Spotify закрыл старый способ воспроизведения для новых аккаунтов.\n\
                             Звук теперь идёт через официальный Spotify Soloist — это один раз.",
                        )
                        .size(15.0)
                        .color(muted()),
                    );
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new("1. Открой страницу и создай ключ (нужен Spotify Premium)")
                            .size(14.0)
                            .color(txt()),
                    );
                    ui.add_space(8.0);
                    let b = egui::Button::new(
                        RichText::new("  Открыть страницу ключа  ")
                            .size(14.5)
                            .strong()
                            .color(on_accent()),
                    )
                    .fill(accent())
                    .min_size(Vec2::new(260.0, 40.0));
                    if ui.add(b).clicked() {
                        let _ = webbrowser::open(player::KEY_PAGE);
                    }
                    ui.add_space(22.0);
                    ui.label(
                        RichText::new("2. Скопируй ключ и вставь его сюда")
                            .size(14.0)
                            .color(txt()),
                    );
                    ui.add_space(8.0);
                    let resp = ui.add_sized(
                        [440.0, 38.0],
                        egui::TextEdit::singleline(&mut self.key_input)
                            .hint_text("API key")
                            .margin(Vec2::new(10.0, 9.0)),
                    );
                    let _ = resp;
                    ui.add_space(14.0);
                    let ok = egui::Button::new(
                        RichText::new("  Сохранить и включить  ")
                            .size(15.5)
                            .strong()
                            .color(on_accent()),
                    )
                    .fill(accent())
                    .min_size(Vec2::new(260.0, 44.0));
                    if ui.add(ok).clicked() {
                        let key = self.key_input.trim().to_string();
                        if key.len() < 16 {
                            self.err = Some("Ключ выглядит слишком коротким — скопируй его целиком".into());
                        } else if let Err(e) = player::save_key(&key) {
                            self.err = Some(e);
                        } else {
                            self.err = None;
                            self.key_input.clear();
                            self.spawn_soloist();
                            self.screen = Screen::Main;
                            self.ctrl(api::Req::Devices);
                        }
                    }
                    if let Some(e) = &self.err {
                        ui.add_space(18.0);
                        ui.label(
                            RichText::new(e)
                                .size(13.0)
                                .color(danger_col()),
                        );
                    }
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(
                            "Ключ хранится только на этом компьютере и никуда не отправляется.",
                        )
                        .size(11.5)
                        .color(muted()),
                    );
                });
            });
    }

    // ================= основной экран =================
    fn main_ui(&mut self, ctx: &egui::Context) {
        // Ctrl+M — мини-плеер поверх всех окон.
        if ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::CTRL, egui::Key::M)
        }) {
            self.toggle_mini();
        }
        // Автоскрытие нижней панели. На витринах при включённой настройке
        // панель убрана совсем — все её кнопки живут на самом экране.
        // В остальных разделах она уезжает вниз после паузы без движения
        // мыши и возвращается, как только курсор пошёл к нижнему краю.
        let stage = is_stage(&self.view);
        let auto_hide = self.settings.auto_hide_bar;
        let auto_hide_pages = self.settings.auto_hide_pages;
        let active = ctx.input(|i| {
            i.pointer.delta() != Vec2::ZERO
                || i.pointer.any_click()
                || i.pointer.any_pressed()
                || i.raw_scroll_delta != Vec2::ZERO
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        if active {
            self.last_activity = Instant::now();
        }
        let near_bottom = ctx
            .input(|i| i.pointer.hover_pos())
            .map(|p| p.y >= ctx.screen_rect().bottom() - 6.0)
            .unwrap_or(false);
        let bar_target = if stage {
            if auto_hide {
                0.0
            } else {
                110.0
            }
        } else if !auto_hide || !auto_hide_pages {
            110.0
        } else if self.last_activity.elapsed() < Duration::from_secs(3)
            || near_bottom
            || self.dev_open
        {
            110.0
        } else {
            0.0
        };
        let dt = ctx.input(|i| i.stable_dt.min(0.1));
        if (bar_target - self.bar_h).abs() > 0.4 {
            let k = 1.0 - (-dt / 0.13).exp();
            self.bar_h += (bar_target - self.bar_h) * k;
            ctx.request_repaint();
        } else {
            self.bar_h = bar_target;
        }
        if self.bar_h > 1.0 {
            let h = self.bar_h;
            egui::TopBottomPanel::bottom("player")
                .exact_height(h)
                .frame(egui::Frame::NONE.fill(sidebar()))
                .show(ctx, |ui| {
                    // Содержимое всегда раскладываем в полную высоту 110 —
                    // при анимации панель просто уезжает за нижний край.
                    let panel = ui.max_rect();
                    let full = Rect::from_min_size(
                        panel.left_top(),
                        Vec2::new(panel.width(), 110.0),
                    );
                    let inner = full.shrink2(Vec2::new(18.0, 12.0));
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(inner)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| self.player_bar(ui),
                    );
                });
        }

        let stage = is_stage(&self.view);
        // Автоскрытие панелей: общий переключатель («Скрывать левую и
        // верхнюю панели») или отдельные переключатели для витрин. Спрятанные
        // панели плавно выезжают, когда курсор подходит к их краю. Пока идёт
        // перетаскивание или открыто меню, панели не закрываются.
        let auto_left = self.settings.hide_side_panels
            || (stage && self.settings.hide_left_stage);
        let auto_top = self.settings.hide_side_panels
            || (stage && self.settings.hide_top_stage);
        let screen = ctx.screen_rect();
        let ptr = ctx.input(|i| i.pointer.hover_pos());
        let busy = ctx.input(|i| i.pointer.any_down())
            || self.dragging.is_some()
            || self.dev_open
            || self.bell_open
            || self.pl_dialog
            || self.track_menu.is_some()
            || self.pl_menu.is_some()
            || self.pl_delete.is_some();
        let full_side_w = self.settings.sidebar_w.clamp(96.0, 460.0);
        let top_visible_h = if auto_top { self.top_h_anim } else { 62.0 };
        if auto_left {
            let near_left = ptr
                .map(|p| p.x <= screen.left() + 8.0)
                .unwrap_or(false);
            let inside_side = ptr
                .map(|p| {
                    p.x <= screen.left() + full_side_w + 2.0
                        && p.y >= screen.top() + top_visible_h
                        && p.y <= screen.bottom() - self.bar_h + 2.0
                })
                .unwrap_or(false);
            if near_left || (self.side_open && (inside_side || busy)) {
                self.side_open = true;
            } else if !busy {
                self.side_open = false;
            }
        } else {
            self.side_open = true;
        }
        if auto_top {
            let top_left = screen.left() + self.side_w_anim - 2.0;
            let near_top = ptr
                .map(|p| p.y <= screen.top() + 8.0 && p.x >= top_left)
                .unwrap_or(false);
            let inside_top = ptr
                .map(|p| p.y <= screen.top() + 64.0 && p.x >= top_left)
                .unwrap_or(false);
            if near_top || (self.top_open && (inside_top || busy)) {
                self.top_open = true;
            } else if !busy {
                self.top_open = false;
            }
        } else {
            self.top_open = true;
        }
        let dt = ctx.input(|i| i.stable_dt.min(0.1));
        let k = 1.0 - (-dt / 0.12).exp();
        let side_target = if self.side_open { full_side_w } else { 0.0 };
        let top_target = if self.top_open { 62.0 } else { 0.0 };
        let mut panels_animating = false;
        if (side_target - self.side_w_anim).abs() > 0.4 {
            self.side_w_anim += (side_target - self.side_w_anim) * k;
            panels_animating = true;
        } else {
            self.side_w_anim = side_target;
        }
        if (top_target - self.top_h_anim).abs() > 0.4 {
            self.top_h_anim += (top_target - self.top_h_anim) * k;
            panels_animating = true;
        } else {
            self.top_h_anim = top_target;
        }
        if panels_animating {
            ctx.request_repaint();
        }

        // Левую панель можно тянуть за правый край: узкая — только обложки,
        // широкая — обложки с названиями. В узком режиме отступы меньше,
        // чтобы обложки были крупнее. Пока панель выезжает или уезжает,
        // ширина задаётся анимацией.
        let compact_side = self.settings.compact_side || self.settings.sidebar_w < 165.0;
        let margin_x = if compact_side { 6 } else { 14 };
        if self.side_w_anim > 1.0 {
            let fully_shown = self.side_open
                && (self.side_w_anim - full_side_w).abs() <= 0.5
                && self.side_w_anim >= 96.0;
            let mut panel = egui::SidePanel::left("side").frame(
                egui::Frame::NONE
                    .fill(sidebar())
                    .inner_margin(egui::Margin::symmetric(margin_x, 14)),
            );
            if fully_shown {
                panel = panel
                    .resizable(true)
                    .default_width(full_side_w)
                    .width_range(96.0..=460.0);
            } else {
                panel = panel
                    .resizable(false)
                    .exact_width(self.side_w_anim.max(1.0));
            }
            let side = panel.show(ctx, |ui| self.sidebar(ui));
            if fully_shown {
                let w = side.response.rect.width();
                if (w - self.settings.sidebar_w).abs() > 1.0 {
                    self.settings.sidebar_w = w;
                    self.settings_dirty = Some(Instant::now());
                }
                self.side_w_anim = w.clamp(96.0, 460.0);
            }
        }

        // Верхняя панель прячется за верхний край и выезжает, когда курсор
        // подходит к верху окна. Содержимое всегда раскладывается в полную
        // высоту 62 — при анимации панель просто уезжает за верхний край.
        if self.top_h_anim > 1.0 {
            egui::TopBottomPanel::top("top")
                .exact_height(self.top_h_anim)
                .frame(egui::Frame::NONE.fill(sidebar()))
                .show(ctx, |ui| {
                    let panel = ui.max_rect();
                    let full = Rect::from_min_size(
                        panel.left_top(),
                        Vec2::new(panel.width(), 62.0),
                    );
                    let inner = full.shrink2(Vec2::new(24.0, 12.0));
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(inner)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| self.topbar(ui),
                    );
                });
        }

        if self.device_id.is_none() {
            egui::TopBottomPanel::top("notice")
                .exact_height(44.0)
                .frame(
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(0x2a, 0x22, 0x10))
                        .inner_margin(egui::Margin::symmetric(24, 8)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Звук ещё не подключён. Открой Spotify и выбери устройство «Spotylite» в списке устройств.",
                            )
                            .size(12.5)
                            .color(Color32::from_rgb(0xf0, 0xd0, 0x80)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Проверить").clicked() {
                                self.ctrl(api::Req::Devices);
                            }
                            if ui.small_button("Ключ").clicked() {
                                self.key_input = player::load_key().unwrap_or_default();
                                self.screen = Screen::SoloistKey;
                            }
                        });
                    });
                });
        }

        if self.queue_open && !(stage && self.settings.hide_right_stage) {
            egui::SidePanel::right("queue")
                .exact_width(318.0)
                .resizable(false)
                .frame(
                    egui::Frame::NONE
                        .fill(sidebar())
                        .inner_margin(egui::Margin::symmetric(14, 14)),
                )
                .show(ctx, |ui| self.side_panel(ui));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bg()).inner_margin(egui::Margin::symmetric(24, 14)))
            .show(ctx, |ui| self.content(ui));

        if self.dev_open {
            let gap = self.bar_h.max(0.0) + 6.0;
            self.device_popup(ctx, gap);
        }
        self.toast_ui(ctx);
        self.bell_ui(ctx);
        self.track_menu_ui(ctx);
        self.pl_menu_ui(ctx);
        self.window_chrome(ctx);
    }

    /// Своё окно без системного заголовка: полоса перетаскивания и рамки
    /// изменения размера. Три кружка рисуются в верхней панели справа.
    fn window_chrome(&mut self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        // Кружки живут в верхней панели справа, поэтому показываем их,
        // пока курсор в её пределах (с небольшим запасом вниз).
        let near_top = ctx
            .input(|i| i.pointer.hover_pos())
            .map(|p| p.y <= screen.top() + 66.0)
            .unwrap_or(false);
        // Плавное появление/исчезновение, чтобы не мигало на границе.
        let dt = ctx.input(|i| i.stable_dt.min(0.1));
        let target = if near_top { 1.0 } else { 0.0 };
        if (target - self.title_alpha).abs() > 0.004 {
            let k = 1.0 - (-dt / 0.10).exp();
            self.title_alpha += (target - self.title_alpha) * k;
            ctx.request_repaint();
        } else {
            self.title_alpha = target;
        }
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        egui::Area::new(egui::Id::new("window_chrome"))
            .fixed_pos(screen.left_top())
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                // Маленький невидимый уголок: область не должна перекрывать клики.
                let _ = ui.allocate_exact_size(Vec2::new(84.0, 24.0), Sense::hover());

                // --- перетаскивание за пустую полоску вверху слева ---
                // Правую панель и поиск не трогаем: там свои кнопки.
                {
                    let right = screen.left() + self.settings.sidebar_w.max(96.0);
                    let strip = Rect::from_min_max(
                        egui::pos2(screen.left() + 8.0, screen.top()),
                        egui::pos2(right, screen.top() + 24.0),
                    );
                    let resp =
                        ui.interact(strip, egui::Id::new("title_drag"), Sense::click_and_drag());
                    if resp.drag_started() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    if resp.double_clicked() {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                    }
                }

                // --- рамки изменения размера ---
                if !maximized {
                    let e = 6.0;
                    let (l, t, r, b) = (screen.left(), screen.top(), screen.right(), screen.bottom());
                    let p = |x: f32, y: f32| egui::pos2(x, y);
                    let zones = [
                        (Rect::from_min_max(p(l + e, t), p(r - e, t + e)), egui::ResizeDirection::North),
                        (Rect::from_min_max(p(l + e, b - e), p(r - e, b)), egui::ResizeDirection::South),
                        (Rect::from_min_max(p(l, t + e), p(l + e, b - e)), egui::ResizeDirection::West),
                        (Rect::from_min_max(p(r - e, t + e), p(r, b - e)), egui::ResizeDirection::East),
                        (Rect::from_min_max(p(l, t), p(l + e, t + e)), egui::ResizeDirection::NorthWest),
                        (Rect::from_min_max(p(r - e, t), p(r, t + e)), egui::ResizeDirection::NorthEast),
                        (Rect::from_min_max(p(l, b - e), p(l + e, b)), egui::ResizeDirection::SouthWest),
                        (Rect::from_min_max(p(r - e, b - e), p(r, b)), egui::ResizeDirection::SouthEast),
                    ];
                    for (i, (rect, dir)) in zones.into_iter().enumerate() {
                        let resp = ui.interact(
                            rect,
                            egui::Id::new(("resize_edge", i)),
                            Sense::drag(),
                        );
                        if resp.hovered() || resp.dragged() {
                            ui.ctx().set_cursor_icon(match dir {
                                egui::ResizeDirection::North | egui::ResizeDirection::South => {
                                    egui::CursorIcon::ResizeVertical
                                }
                                egui::ResizeDirection::East | egui::ResizeDirection::West => {
                                    egui::CursorIcon::ResizeHorizontal
                                }
                                egui::ResizeDirection::NorthEast
                                | egui::ResizeDirection::SouthWest => {
                                    egui::CursorIcon::ResizeNeSw
                                }
                                _ => egui::CursorIcon::ResizeNwSe,
                            });
                        }
                        if resp.drag_started() {
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
                        }
                    }
                }

            });
    }

    /// Перетаскивание окна за верхнюю полосу (она же — место для «светофора»).
    fn drag_window(&self, ui: &egui::Ui, id: &str) {
        let mut rect = ui.max_rect();
        // Захватываем и верхний отступ панели, чтобы «за пустое место» тоже тащилось.
        rect.min.y -= 12.0;
        let resp = ui.interact(rect, egui::Id::new(id), Sense::click_and_drag());
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if resp.double_clicked() {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
    }

    /// Вернуть главное окно из трея (или с панели задач) и дать ему фокус.
    fn show_window(&mut self) {
        self.hidden = false;
        shell::set_main_cloaked(false);
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.ctx.request_repaint();
    }

    /// Спрятать главное окно в трей; в первый раз показываем подсказку-шарик.
    fn hide_to_tray(&mut self) {
        if self.hidden {
            return;
        }
        self.hidden = true;
        let cloaked = shell::set_main_cloaked(true);
        if !cloaked {
            // Запасной путь, если DWM недоступен: обычное скрытие окна.
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        if !self.tray_hint_shown {
            self.tray_hint_shown = true;
            shell::balloon();
        }
    }

    /// Медиа-клавиша «играть/пауза» и пункт меню трея.
    fn media_toggle_play(&mut self) {
        if let Some(d) = self.cmd_device() {
            if self.playing {
                self.ctrl(api::Req::Pause(d));
            } else {
                self.ctrl(api::Req::Resume(d));
            }
            self.playing = !self.playing;
            self.pos_at = Instant::now();
            self.poll_soon();
            self.ctx.request_repaint();
        }
    }

    /// Медиа-клавиши «следующий» (next = true) и «предыдущий».
    fn skip_track(&mut self, next: bool) {
        if let Some(d) = self.cmd_device() {
            // Ручной переход отменяет ожидание принудительного трека
            // и запланированную остановку после текущего.
            self.queue_force = None;
            self.queue_stop = false;
            if next {
                self.ctrl(api::Req::Next(d));
            } else {
                self.ctrl(api::Req::Prev(d));
            }
            self.poll_soon();
            self.ctx.request_repaint();
        }
    }

    /// Попросить Spotify подписать или отписать от исполнителя (в фоне).
    fn toggle_follow(&mut self, id: &str, follow: bool) {
        if id.is_empty() || self.artist_follow_busy {
            return;
        }
        self.artist_follow_busy = true;
        self.req(api::Req::FollowArtist {
            id: id.to_string(),
            follow,
        });
    }

    /// Подписка на исполнителя изменилась — обновляем кнопку и показываем тост.
    fn on_artist_followed(&mut self, id: &str, follow: bool) {
        self.artist_follow_busy = false;
        let mut name = String::new();
        if let Some(a) = &mut self.artist {
            if a.id == id {
                a.following = follow;
                name = a.name.clone();
            }
        }
        let text = if name.is_empty() {
            if follow {
                "Подписка оформлена".to_string()
            } else {
                "Отписка оформлена".to_string()
            }
        } else if follow {
            format!("Вы подписались: {name}")
        } else {
            format!("Вы отписались: {name}")
        };
        self.toast(text);
    }

    /// Открыть или закрыть мини-плеер.
    fn toggle_mini(&mut self) {
        if self.mini_open {
            self.mini_open = false;
            self.mini_pos = None;
            return;
        }
        // Появляется у правого нижнего угла главного окна.
        let (mw, mh) = (self.mini_size.x, self.mini_size.y);
        self.mini_pos = self.ctx.input(|i| i.viewport().outer_rect).map(|r| {
            egui::pos2(
                (r.right() - mw - 24.0).max(0.0),
                (r.bottom() - mh - 48.0).max(0.0),
            )
        });
        self.mini_fresh = true;
        self.mini_open = true;
    }

    /// Маленькое окно поверх всех окон: обложка, трек, строка текста и кнопки.
    /// Окно тянется за края и углы — раскладка подстраивается под размер.
    fn mini_player(&mut self, ctx: &egui::Context) {
        let mut builder = egui::ViewportBuilder::default()
            .with_title("spotylite — мини")
            .with_resizable(true)
            .with_min_inner_size([MINI_MIN_W, MINI_MIN_H])
            .with_max_inner_size([MINI_MAX_W, MINI_MAX_H])
            .with_decorations(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop);
        // Размер и позицию задаём только при открытии. Иначе каждый кадр
        // уходит команда «поставь прошлый размер», и окно дрожит при ресайзе.
        if self.mini_fresh {
            builder = builder.with_inner_size([self.mini_size.x, self.mini_size.y]);
            if let Some(pos) = self.mini_pos {
                builder = builder.with_position(pos);
            }
        }

        let mut hide = false;
        let mut closed = false;
        let mut show_main = false;
        let mut pointer_down = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("spotylite_mini"),
            builder,
            |ctx, _class| {
                if ctx.input(|i| i.viewport().close_requested()) {
                    closed = true;
                }
                pointer_down = ctx.input(|i| i.pointer.primary_down());
                // Запоминаем размер: после сжатия окно должно открыться таким же.
                if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
                    self.mini_size = r.size();
                }
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::NONE
                            .fill(sidebar()),
                    )
                    .show(ctx, |ui| {
                        // ui.max_rect() — всё окно, включая самые края: по ним
                        // и тянем размер. Отступ для содержимого делаем сами.
                        let full = ui.max_rect();

                        // Пустые места окна тащат его; двойной клик — на главное окно.
                        let drag = ui.interact(
                            full,
                            egui::Id::new("mini_drag"),
                            Sense::click_and_drag(),
                        );
                        if drag.drag_started() {
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                        if drag.double_clicked() {
                            show_main = true;
                        }

                        let inner = full.shrink2(egui::vec2(12.0, 10.0));

                        // Края окна тянутся мышью: заголовка нет, поэтому зоны
                        // для ресайза делаем сами. Кнопки рисуются позже и
                        // забирают клики себе, так что контролам они не мешают.
                        let edge = 7.0;
                        let corner = 14.0;
                        for (dir, key, rect, cursor) in [
                            (
                                egui::ResizeDirection::West,
                                "w",
                                Rect::from_min_max(
                                    full.min,
                                    egui::pos2(full.left() + edge, full.bottom()),
                                ),
                                egui::CursorIcon::ResizeHorizontal,
                            ),
                            (
                                egui::ResizeDirection::East,
                                "e",
                                Rect::from_min_max(
                                    egui::pos2(full.right() - edge, full.top()),
                                    full.max,
                                ),
                                egui::CursorIcon::ResizeHorizontal,
                            ),
                            (
                                egui::ResizeDirection::North,
                                "n",
                                Rect::from_min_max(
                                    full.min,
                                    egui::pos2(full.right(), full.top() + edge),
                                ),
                                egui::CursorIcon::ResizeVertical,
                            ),
                            (
                                egui::ResizeDirection::South,
                                "s",
                                Rect::from_min_max(
                                    egui::pos2(full.left(), full.bottom() - edge),
                                    full.max,
                                ),
                                egui::CursorIcon::ResizeVertical,
                            ),
                            (
                                egui::ResizeDirection::NorthWest,
                                "nw",
                                Rect::from_min_max(
                                    full.min,
                                    egui::pos2(full.left() + corner, full.top() + corner),
                                ),
                                egui::CursorIcon::ResizeNwSe,
                            ),
                            (
                                egui::ResizeDirection::NorthEast,
                                "ne",
                                Rect::from_min_max(
                                    egui::pos2(full.right() - corner, full.top()),
                                    egui::pos2(full.right(), full.top() + corner),
                                ),
                                egui::CursorIcon::ResizeNeSw,
                            ),
                            (
                                egui::ResizeDirection::SouthWest,
                                "sw",
                                Rect::from_min_max(
                                    egui::pos2(full.left(), full.bottom() - corner),
                                    egui::pos2(full.left() + corner, full.bottom()),
                                ),
                                egui::CursorIcon::ResizeNeSw,
                            ),
                            (
                                egui::ResizeDirection::SouthEast,
                                "se",
                                Rect::from_min_max(
                                    egui::pos2(full.right() - corner, full.bottom() - corner),
                                    full.max,
                                ),
                                egui::CursorIcon::ResizeNwSe,
                            ),
                        ] {
                            let grip = ui.interact(
                                rect,
                                egui::Id::new(("mini_grip", key)),
                                Sense::drag(),
                            );
                            if grip.hovered() {
                                ui.ctx().set_cursor_icon(cursor);
                            }
                            if grip.drag_started() {
                                ui.ctx()
                                    .send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
                            }
                        }

                        // Чем меньше окно, тем меньше элементов: сначала убираем
                        // обложку, потом строку текста, потом лишние кнопки.
                        let w = inner.width();
                        let h = inner.height();
                        let cover_on = w >= 396.0 && h >= 66.0;
                        let line_on = w >= 306.0 && h >= 84.0;
                        let extra_on = w >= 262.0;

                        // Обложка слева — та же, что в нижней панели.
                        let cover = 54.0;
                        let mut col_left = inner.left();
                        if cover_on {
                            let cover_rect = Rect::from_min_size(
                                egui::pos2(inner.left(), inner.center().y - cover * 0.5),
                                Vec2::splat(cover),
                            );
                            let cover_url = self
                                .now
                                .as_ref()
                                .and_then(|t| t.image_big.clone().or_else(|| t.image.clone()));
                            let tex = cover_url
                                .as_deref()
                                .and_then(|u| self.tex(u))
                                .map(|t| t.id());
                            match tex {
                                Some(id) => {
                                    ui.put(
                                        cover_rect,
                                        egui::Image::from_texture(
                                            egui::load::SizedTexture::new(
                                                id,
                                                Vec2::splat(cover),
                                            ),
                                        )
                                        .corner_radius(8),
                                    );
                                }
                                None => {
                                    ui.painter().rect_filled(
                                        cover_rect,
                                        CornerRadius::same(8),
                                        card_hover(),
                                    );
                                }
                            }
                            col_left = cover_rect.right() + 12.0;
                        }

                        // Правая колонка: название, строка текста, кнопки.
                        let col =
                            Rect::from_min_max(egui::pos2(col_left, inner.top()), inner.max);
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(col)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                // Блок центрируем по высоте; в низком окне
                                // отступы поменьше, чтобы всё влезло.
                                let title_h = if h < 90.0 { 17.0 } else { 19.0 };
                                // Полоса перемотки появляется, когда по высоте
                                // есть место: в самом низком окне остаются только
                                // название и кнопки.
                                let seek_on = extra_on && h >= 92.0 && self.now.is_some();
                                let (gap_row, gap_seek) = if seek_on {
                                    if h < 104.0 { (2.0, 4.0) } else { (6.0, 6.0) }
                                } else if h < 90.0 {
                                    (4.0, 0.0)
                                } else {
                                    (8.0, 0.0)
                                };
                                let block = title_h
                                    + if line_on { 2.0 + 16.0 } else { 0.0 }
                                    + gap_row
                                    + if seek_on { 12.0 + gap_seek } else { 0.0 }
                                    + 34.0;
                                ui.add_space(((h - block) * 0.5).max(1.0));
                                // Название трека и крестик.
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let title = self
                                        .now
                                        .as_ref()
                                        .map(|t| t.name.clone())
                                        .unwrap_or_else(|| "Ничего не играет".to_string());
                                    let title_w = (ui.available_width() - 24.0).max(60.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(title_w, title_h),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            // set_min_width держит место под всю строку,
                                            // иначе крестик прилипает к концу названия.
                                            ui.set_min_width(title_w);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(title)
                                                        .size(13.0)
                                                        .strong()
                                                        .color(txt()),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                    ui.add_space(4.0);
                                    let x = ui.add(
                                        egui::Button::new(
                                            RichText::new("✕").size(12.0).color(muted()),
                                        )
                                        .frame(false),
                                    );
                                    if x.on_hover_text("Скрыть мини-плеер").clicked() {
                                        hide = true;
                                    }
                                });

                                if line_on {
                                    // Одна строка: текст песни, а если его нет — исполнитель.
                                    let line = if self.now.is_some() {
                                        self.current_lyric()
                                            .or_else(|| {
                                                self.now.as_ref().map(|t| t.artists.clone())
                                            })
                                            .unwrap_or_default()
                                    } else {
                                        "Выбери трек в главном окне".to_string()
                                    };
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(line).size(11.5).color(muted()),
                                        )
                                        .truncate(),
                                    );
                                }
                                ui.add_space(gap_row);
                                if seek_on {
                                    self.mini_seek_row(ui);
                                    ui.add_space(gap_seek);
                                }

                                // Перемешивание, транспорт и DJ — по центру; лайк — справа.
                                // В узком окне перемешивание и DJ убираем.
                                let row = if extra_on {
                                    26.0 + 6.0 + 26.0 + 6.0 + 34.0 + 6.0 + 26.0 + 8.0 + 34.0
                                } else {
                                    26.0 + 6.0 + 34.0 + 6.0 + 26.0
                                };
                                let lead = ((ui.available_width() - row) * 0.5).max(0.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.add_space(lead);
                                    if extra_on {
                                        let sh = icon_btn_state(
                                            ui,
                                            26.0,
                                            Icon::Shuffle,
                                            self.shuffle.is_on(),
                                        );
                                        if self.shuffle.is_smart() {
                                            ui.painter().circle_filled(
                                                egui::pos2(sh.rect.right() - 2.0, sh.rect.top() + 4.0),
                                                2.2,
                                                accent(),
                                            );
                                        }
                                        let hint = match self.shuffle {
                                            ShuffleMode::Off => "Перемешивание выключено",
                                            ShuffleMode::On => "Обычное перемешивание",
                                            ShuffleMode::Smart => {
                                                "Умное перемешивание: подмешивает похожие треки"
                                            }
                                        };
                                        if sh.on_hover_text(hint).clicked() {
                                            if self.dj {
                                                self.toast(
                                                    "В режиме DJ Spotify сам управляет очередью",
                                                );
                                            } else {
                                                let next = match self.shuffle {
                                                    ShuffleMode::Off => ShuffleMode::On,
                                                    ShuffleMode::On => ShuffleMode::Smart,
                                                    ShuffleMode::Smart => ShuffleMode::Off,
                                                };
                                                self.shuffle = next;
                                                self.smart_mark = 0;
                                                if self.playback_ours {
                                                    if let Some(d) = self.cmd_device() {
                                                        self.ctrl(api::Req::Shuffle(
                                                            d,
                                                            next.is_on(),
                                                        ));
                                                        self.poll_soon();
                                                    }
                                                }
                                            }
                                        }
                                        ui.add_space(6.0);
                                    }
                                    if icon_btn(ui, 26.0, Icon::Prev).clicked() {
                                        self.skip_track(false);
                                    }
                                    ui.add_space(6.0);
                                    let big = if self.playing {
                                        Icon::Pause
                                    } else {
                                        Icon::Play
                                    };
                                    if icon_btn(ui, 34.0, big).clicked() {
                                        if let Some(d) = self.cmd_device() {
                                            if self.playing {
                                                self.ctrl(api::Req::Pause(d));
                                            } else {
                                                self.ctrl(api::Req::Resume(d));
                                            }
                                            self.playing = !self.playing;
                                            self.pos_at = Instant::now();
                                            self.poll_soon();
                                        }
                                    }
                                    ui.add_space(6.0);
                                    if icon_btn(ui, 26.0, Icon::Next).clicked() {
                                        self.skip_track(true);
                                    }
                                    if extra_on {
                                        ui.add_space(8.0);
                                        // DJ — как в нижней панели, только компактнее.
                                        let dj = egui::Button::new(
                                            RichText::new("DJ").size(11.5).strong().color(
                                                if self.dj {
                                                    on_accent()
                                                } else {
                                                    muted()
                                                },
                                            ),
                                        )
                                        .fill(if self.dj {
                                            accent()
                                        } else {
                                            card()
                                        })
                                        .corner_radius(11)
                                        .min_size(Vec2::new(34.0, 22.0));
                                        let dj = ui.add(dj).on_hover_text(
                                            "DJ: клик — включить Spotify DJ, зажать — открыть чат с DJ",
                                        );
                                        self.dj_button(&dj, true);
                                    }
                                    ui.add_space(
                                        (ui.available_width() - 24.0).max(6.0),
                                    );
                                    let liked = self
                                        .now
                                        .as_ref()
                                        .map(|t| self.liked.contains(&t.uri))
                                        .unwrap_or(false);
                                    if like_btn(ui, 22.0, liked).clicked() {
                                        if let Some(t) = self.now.clone() {
                                            self.req(api::Req::ToggleLike(t.uri, !liked));
                                        }
                                    }
                                });
                            },
                        );
                    });
                if closed {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            },
        );
        self.mini_fresh = false;

        if hide || closed {
            self.mini_open = false;
            self.mini_pos = None;
        } else if !pointer_down {
            // Если окно всё же вышло за пределы (например, его сжали
            // программно), возвращаем допустимый размер — но только когда
            // мышь отпущена, чтобы не спорить с перетаскиванием края.
            let fixed = egui::vec2(
                self.mini_size.x.clamp(MINI_MIN_W, MINI_MAX_W),
                self.mini_size.y.clamp(MINI_MIN_H, MINI_MAX_H),
            );
            if (fixed.x - self.mini_size.x).abs() > 0.5
                || (fixed.y - self.mini_size.y).abs() > 0.5
            {
                self.mini_size = fixed;
                ctx.send_viewport_cmd_to(
                    egui::ViewportId::from_hash_of("spotylite_mini"),
                    egui::ViewportCommand::InnerSize(fixed),
                );
            }
        }
        if show_main {
            ctx.send_viewport_cmd_to(
                egui::ViewportId::ROOT,
                egui::ViewportCommand::Minimized(false),
            );
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
        }
    }

    /// Компактная полоса перемотки для мини-плеера: время по краям и
    /// тонкая линия с бегунком между ними.
    fn mini_seek_row(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 12.0),
            Sense::hover(),
        );
        let dur = self.dur.max(1);
        let played = if self.seeking { self.pos } else { self.shown_pos() };
        let cur = fmt_time(played.min(dur));
        let total = fmt_time(dur);
        let font = FontId::proportional(9.5);
        let tw = |label: &str| {
            ui.fonts(|f| {
                f.layout_no_wrap(label.to_owned(), font.clone(), muted())
                    .size()
                    .x
            })
        };
        let cur_w = tw(&cur);
        let total_w = tw(&total);
        let line_l = rect.left() + cur_w + 6.0;
        let line_r = rect.right() - total_w - 6.0;
        if line_r - line_l < 36.0 {
            return;
        }
        let line = Rect::from_min_max(
            egui::pos2(line_l, rect.center().y - 1.5),
            egui::pos2(line_r, rect.center().y + 1.5),
        );
        // Зона захвата — только сама линия (чуть выше и ниже), чтобы клик по
        // времени не перематывал трек.
        let hit = line.expand2(Vec2::new(2.0, 6.0));
        let resp = ui.interact(
            hit,
            egui::Id::new("mini_seek"),
            Sense::click_and_drag(),
        );
        self.seek_from_pointer(&resp, hit);
        let frac = (if self.seeking { self.pos } else { self.shown_pos() }.min(dur) as f32
            / dur as f32)
            .clamp(0.0, 1.0);
        let p = ui.painter();
        p.rect_filled(
            line,
            CornerRadius::same(2),
            overlay_alpha(46),
        );
        if frac > 0.0 {
            let fw = (line.width() * frac).max(3.0);
            let fill = Rect::from_min_size(line.min, Vec2::new(fw, line.height()));
            p.rect_filled(fill, CornerRadius::same(2), accent());
        }
        let kx = line.left() + line.width() * frac;
        let kr = if resp.hovered() || self.seeking { 4.5 } else { 3.0 };
        p.circle_filled(egui::pos2(kx, rect.center().y), kr, txt());
        p.text(
            egui::pos2(rect.left(), rect.center().y),
            Align2::LEFT_CENTER,
            &cur,
            font.clone(),
            if self.seeking { accent() } else { muted() },
        );
        p.text(
            egui::pos2(rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            &total,
            font,
            muted(),
        );
        let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    /// Оверлей чата с DJ: затемнение и окно чата по центру.
    fn dj_chat_ui(&mut self, ctx: &egui::Context) {
        if !self.dj_chat {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.close_dj_chat();
            return;
        }
        let screen = ctx.screen_rect();
        // Затемнение: клик мимо окна закрывает чат.
        let mut dim_clicked = false;
        egui::Area::new(egui::Id::new("dj_chat_dim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(165));
                if resp.clicked() {
                    dim_clicked = true;
                }
            });
        if dim_clicked {
            self.close_dj_chat();
            return;
        }

        let w = 486.0_f32.min(screen.width() - 32.0).max(300.0);
        let h = 610.0_f32.min(screen.height() - 32.0).max(320.0);
        let pos = egui::pos2(screen.center().x - w / 2.0, screen.center().y - h / 2.0);
        let head_h = 62.0_f32;
        let footer_h = 98.0_f32;
        let list_h = (h - head_h - footer_h).max(80.0);

        let mut close = false;
        let mut submit: Option<String> = None;
        let mut mic_clicked = false;
        let mut enter_pressed = false;

        egui::Area::new(egui::Id::new("dj_chat"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(sidebar())
                    .stroke(Stroke::new(1.0_f32, stroke_col()))
                    .corner_radius(18)
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 10],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(150),
                    })
                    .inner_margin(egui::Margin::same(0))
                    .show(ui, |ui| {
                        ui.set_width(w);
                        ui.set_height(h);
                        ui.spacing_mut().item_spacing = Vec2::ZERO;

                        // ---------- шапка ----------
                        let (head, _) =
                            ui.allocate_exact_size(Vec2::new(w, head_h), Sense::hover());
                        {
                            let p = ui.painter();
                            let av = egui::pos2(head.left() + 36.0, head.center().y);
                            p.circle_filled(av, 18.0, accent());
                            p.text(
                                av,
                                Align2::CENTER_CENTER,
                                "DJ",
                                FontId::proportional(12.0),
                                on_accent(),
                            );
                            p.text(
                                egui::pos2(av.x + 28.0, head.center().y - 9.0),
                                Align2::LEFT_CENTER,
                                "DJ",
                                FontId::proportional(16.0),
                                txt(),
                            );
                            p.text(
                                egui::pos2(av.x + 28.0, head.center().y + 10.0),
                                Align2::LEFT_CENTER,
                                "скажи или напиши, что включить",
                                FontId::proportional(11.5),
                                muted(),
                            );
                            p.line_segment(
                                [
                                    egui::pos2(head.left() + 16.0, head.bottom() - 0.5),
                                    egui::pos2(head.right() - 16.0, head.bottom() - 0.5),
                                ],
                                Stroke::new(1.0_f32, stroke_col()),
                            );
                        }
                        let xr = Rect::from_center_size(
                            egui::pos2(head.right() - 32.0, head.center().y),
                            Vec2::splat(30.0),
                        );
                        let xresp =
                            ui.interact(xr, egui::Id::new("dj_chat_close"), Sense::click());
                        {
                            let c = xr.center();
                            let r = 5.0;
                            let p = ui.painter();
                            if xresp.hovered() {
                                p.circle_filled(c, 13.0, card_hover());
                            }
                            let st = Stroke::new(
                                1.8_f32,
                                if xresp.hovered() { txt() } else { muted() },
                            );
                            p.line_segment(
                                [egui::pos2(c.x - r, c.y - r), egui::pos2(c.x + r, c.y + r)],
                                st,
                            );
                            p.line_segment(
                                [egui::pos2(c.x + r, c.y - r), egui::pos2(c.x - r, c.y + r)],
                                st,
                            );
                        }
                        if xresp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            close = true;
                        }

                        // ---------- переписка ----------
                        egui::Frame::NONE
                            .inner_margin(egui::Margin::symmetric(16, 0))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("dj_chat_scroll")
                                    .max_height(list_h)
                                    .min_scrolled_height(list_h)
                                    .auto_shrink([false, false])
                                    .stick_to_bottom(true)
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                                        ui.add_space(14.0);
                                        let bubble_max = (w - 32.0) * 0.78;
                                        for m in &self.dj_msgs {
                                            let align = if m.user {
                                                egui::Align::Max
                                            } else {
                                                egui::Align::Min
                                            };
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(ui.available_width(), 0.0),
                                                egui::Layout::top_down(align),
                                                |ui| {
                                                    egui::Frame::NONE
                                                        .fill(if m.user {
                                                            accent()
                                                        } else {
                                                            card()
                                                        })
                                                        .stroke(if m.user {
                                                            Stroke::NONE
                                                        } else {
                                                            Stroke::new(1.0_f32, stroke_col())
                                                        })
                                                        .corner_radius(13)
                                                        .inner_margin(egui::Margin::symmetric(12, 8))
                                                        .show(ui, |ui| {
                                                            ui.set_max_width(bubble_max);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(&m.text)
                                                                        .size(13.5)
                                                                        .color(if m.user {
                                                                            on_accent()
                                                                        } else {
                                                                            txt()
                                                                        }),
                                                                )
                                                                .wrap(),
                                                            );
                                                        });
                                                },
                                            );
                                            ui.add_space(8.0);
                                        }
                                        ui.add_space(4.0);
                                    });
                            });

                        // ---------- ввод ----------
                        ui.allocate_ui_with_layout(
                            Vec2::new(w, footer_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(w);
                                {
                                    let (line, _) = ui
                                        .allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
                                    ui.painter().line_segment(
                                        [
                                            egui::pos2(line.left() + 16.0, line.center().y),
                                            egui::pos2(line.right() - 16.0, line.center().y),
                                        ],
                                        Stroke::new(1.0_f32, stroke_col()),
                                    );
                                }
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                                    ui.add_space(16.0);
                                    let level = f32::from_bits(
                                        dj::VOICE_LEVEL.load(Ordering::Relaxed),
                                    );
                                    let mic = dj_mic_btn(
                                        ui,
                                        38.0,
                                        self.voice_recording,
                                        self.voice_busy,
                                        level,
                                    );
                                    let mic = mic.on_hover_text(if self.voice_recording {
                                        "Закончить запись"
                                    } else if self.voice_busy {
                                        "Идёт распознавание речи…"
                                    } else {
                                        "Сказать голосом"
                                    });
                                    if mic.clicked() {
                                        mic_clicked = true;
                                    }
                                    let input_w =
                                        (w - 16.0 * 2.0 - 38.0 * 2.0 - 8.0 * 2.0 - 20.0).max(80.0);
                                    let edit = egui::TextEdit::singleline(&mut self.dj_input)
                                        .hint_text("Напиши DJ, что включить…")
                                        .font(FontId::proportional(13.5))
                                        .desired_width(input_w)
                                        .margin(Vec2::new(10.0, 10.0));
                                    let eresp = ui.add(edit);
                                    if self.dj_focus {
                                        eresp.request_focus();
                                        self.dj_focus = false;
                                    }
                                    if eresp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    {
                                        enter_pressed = true;
                                    }
                                    let can = !self.dj_input.trim().is_empty();
                                    let send = dj_send_btn(ui, 38.0, can)
                                        .on_hover_text("Отправить (Enter)");
                                    if send.clicked() && can {
                                        submit = Some(self.dj_input.trim().to_string());
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.add_space(18.0);
                                    if self.voice_busy || self.voice_status.is_some() {
                                        let st =
                                            self.voice_status.clone().unwrap_or_default();
                                        ui.label(RichText::new(st).size(11.5).color(accent()));
                                        if self.voice_recording {
                                            ui.label(
                                                RichText::new(
                                                    "· нажми микрофон ещё раз, чтобы закончить",
                                                )
                                                .size(11.5)
                                                .color(muted()),
                                            );
                                        }
                                    } else if self.dj_pending.is_some() {
                                        ui.label(
                                            RichText::new("DJ выполняет запрос…")
                                                .size(11.5)
                                                .color(muted()),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new("Enter — отправить · Esc — закрыть")
                                                .size(11.5)
                                                .color(faint()),
                                        );
                                    }
                                });
                            },
                        );
                    });
            });

        if close {
            self.close_dj_chat();
            return;
        }
        if enter_pressed {
            let text = self.dj_input.trim().to_string();
            if !text.is_empty() {
                submit = Some(text);
            } else {
                self.dj_focus = true;
            }
        }
        if mic_clicked {
            self.dj_mic_click();
        }
        if let Some(text) = submit {
            self.dj_submit_text(text);
        }
        if self.voice_busy {
            ctx.request_repaint_after(Duration::from_millis(70));
        }
    }

    /// Всплывающая подсказка над нижней панелью (умный шафл, DJ и т.п.).
    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((msg, at)) = self.toast.clone() else {
            return;
        };
        if at.elapsed() >= Duration::from_secs(6) {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::new("toast"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-262.0, -114.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(mix_color(bg(), accent(), 0.14))
                    .stroke(Stroke::new(1.0_f32, accent_alpha(120)))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(format!("✦ {msg}")).size(12.5).color(accent()));
                    });
            });
    }

    /// Запрашивает свежие релизы для звоночка (не чаще раза в 10 минут).
    fn refresh_new_releases(&mut self) {
        if self.new_releases_loading {
            return;
        }
        if let Some(at) = self.new_releases_at {
            if at.elapsed() < Duration::from_secs(600) {
                return;
            }
        }
        self.new_releases_loading = true;
        self.req(api::Req::NewReleases);
    }

    /// Звоночек справа сверху: новые релизы (альбомы, синглы, EP).
    fn bell_ui(&mut self, ctx: &egui::Context) {
        if !self.bell_open {
            return;
        }
        let mut open = true;
        let items = self.new_releases.clone();
        let loading = self.new_releases_loading;
        for r in &items {
            self.want_image(r.image.clone());
        }
        let mut open_release: Option<api::NewRelease> = None;
        let area = egui::Area::new(egui::Id::new("bell_menu"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-28.0, 68.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(menu_panel())
                    .stroke(Stroke::new(1.0_f32, stroke_col()))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_width(320.0);
                        ui.set_max_width(340.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Новые релизы")
                                    .size(12.5)
                                    .strong()
                                    .color(txt()),
                            );
                            if loading {
                                ui.add(egui::Spinner::new().size(11.0));
                            }
                        });
                        ui.label(
                            RichText::new("Свежие альбомы и синглы")
                                .size(10.5)
                                .color(muted()),
                        );
                        ui.add_space(6.0);
                        if items.is_empty() {
                            ui.label(
                                RichText::new(if loading {
                                    "Загружаю релизы…"
                                } else {
                                    "Пока ничего нового: загляни позже."
                                })
                                .size(12.0)
                                .color(muted()),
                            );
                            return;
                        }
                        let visible = items.len().min(8) as f32;
                        let rows_h = (visible * 50.0 - 2.0).max(48.0);
                        egui::ScrollArea::vertical()
                            .max_height(rows_h)
                            .min_scrolled_height(rows_h)
                            .id_salt("bell_scroll")
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for r in &items {
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 48.0),
                                        Sense::click(),
                                    );
                                    let resp =
                                        resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if resp.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(7),
                                            card_hover(),
                                        );
                                    }
                                    let img = Rect::from_min_size(
                                        egui::pos2(rect.left() + 4.0, rect.center().y - 19.0),
                                        Vec2::splat(38.0),
                                    );
                                    let tex = r
                                        .image
                                        .as_deref()
                                        .and_then(|u| self.tex(u))
                                        .map(|t| t.id());
                                    match tex {
                                        Some(id) => {
                                            ui.painter()
                                                .image(id, img, uv_full(), Color32::WHITE);
                                        }
                                        None => {
                                            ui.painter().rect_filled(
                                                img,
                                                CornerRadius::same(5),
                                                card(),
                                            );
                                        }
                                    }
                                    let x = img.right() + 9.0;
                                    let tp = ui.painter().with_clip_rect(Rect::from_min_max(
                                        egui::pos2(x, rect.top()),
                                        egui::pos2(rect.right() - 4.0, rect.bottom()),
                                    ));
                                    tp.text(
                                        egui::pos2(x, rect.center().y - 8.0),
                                        Align2::LEFT_CENTER,
                                        &r.name,
                                        FontId::proportional(13.0),
                                        txt(),
                                    );
                                    let mut sub: Vec<String> = Vec::new();
                                    let who = if r.artists.trim().is_empty() {
                                        &r.artist
                                    } else {
                                        &r.artists
                                    };
                                    if !who.trim().is_empty() {
                                        sub.push(who.clone());
                                    }
                                    if !r.kind.is_empty() {
                                        sub.push(r.kind.clone());
                                    }
                                    let when = fmt_release_date(&r.date)
                                        .or_else(|| r.year.map(|y| y.to_string()))
                                        .unwrap_or_default();
                                    if !when.is_empty() {
                                        sub.push(when);
                                    }
                                    tp.text(
                                        egui::pos2(x, rect.center().y + 9.0),
                                        Align2::LEFT_CENTER,
                                        sub.join(" • "),
                                        FontId::proportional(10.8),
                                        muted(),
                                    );
                                    if resp.clicked() {
                                        open_release = Some(r.clone());
                                    }
                                }
                            });
                    });
            });
        let rect = area.response.rect;
        // Клик мимо закрывает меню, но клик по самому звоночку — нет:
        // иначе меню закрывалось бы тем же нажатием, которым открылось.
        let pressed_outside = ctx.input(|i| i.pointer.any_pressed())
            && ctx
                .input(|i| i.pointer.interact_pos())
                .map(|p| {
                    !rect.contains(p)
                        && !self.bell_btn_rect.map(|r| r.contains(p)).unwrap_or(false)
                })
                .unwrap_or(false);
        if pressed_outside {
            open = false;
        }
        if let Some(r) = open_release {
            if !r.album_id.is_empty() {
                self.album_release = Some(r.clone());
                self.navigate(View::Album(r.album_id.clone(), r.name.clone()));
            } else {
                let who = if r.artist.trim().is_empty() {
                    r.artists.trim().to_string()
                } else {
                    r.artist.trim().to_string()
                };
                if !who.is_empty() {
                    self.navigate(View::Artist(r.artist_id.clone(), who));
                }
            }
            open = false;
        }
        self.bell_open = open;
    }

    /// Открыть контекстное меню трека в позиции курсора.
    /// `queue_idx` — если кликнули по строке очереди, её индекс для «Убрать из очереди».
    fn open_track_menu(
        &mut self,
        ctx: &egui::Context,
        t: &api::Track,
        queue_idx: Option<usize>,
    ) {
        let pos = ctx
            .input(|i| i.pointer.interact_pos())
            .unwrap_or_else(|| ctx.screen_rect().center());
        self.track_menu = Some(TrackMenu {
            pos,
            track: t.clone(),
            playlists: false,
            queue_idx,
            opened: Instant::now(),
        });
        self.pl_menu = None;
    }

    fn open_pl_menu(&mut self, ctx: &egui::Context, pl: &api::Playlist) {
        let pos = ctx
            .input(|i| i.pointer.interact_pos())
            .unwrap_or_else(|| ctx.screen_rect().center());
        self.track_menu = None;
        self.pl_menu = Some(PlaylistMenu {
            pos,
            pl: pl.clone(),
            opened: Instant::now(),
        });
    }

    /// Правый клик по плейлисту: изменить сведения, удалить, скопировать ссылку.
    fn pl_menu_ui(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.pl_menu.clone() else {
            return;
        };
        enum Act {
            Edit,
            Delete,
            Copy,
        }
        let pl = menu.pl.clone();
        let mut act: Option<Act> = None;
        let area = egui::Area::new(egui::Id::new("pl_ctx_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.pos)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(menu_panel())
                    .stroke(Stroke::new(1.0_f32, stroke_col()))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(6, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(236.0);
                        ui.set_max_width(236.0);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if menu_item(ui, "✎", "Изменить сведения", false) {
                            act = Some(Act::Edit);
                        }
                        if menu_item(ui, "✕", "Удалить", false) {
                            act = Some(Act::Delete);
                        }
                        menu_sep(ui);
                        if menu_item(ui, "", "Копировать ссылку", false) {
                            act = Some(Act::Copy);
                        }
                    });
            });
        let menu_rect = area.response.rect;
        let click_outside = ctx.input(|i| {
            i.pointer.any_click()
                && i.pointer
                    .interact_pos()
                    .map(|p| !menu_rect.contains(p))
                    .unwrap_or(false)
        });
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut close = escape
            || (click_outside && menu.opened.elapsed() >= Duration::from_millis(120));
        if let Some(a) = act {
            close = true;
            match a {
                Act::Edit => {
                    self.pl_name = pl.name.clone();
                    self.pl_desc = pl.description.clone();
                    self.pl_edit_id = Some(pl.id.clone());
                    self.pl_creating = false;
                    self.pl_err = None;
                    self.pl_dialog = true;
                }
                Act::Delete => {
                    self.pl_delete = Some(pl.clone());
                    self.pl_deleting = false;
                }
                Act::Copy => {
                    let url = if pl.id.starts_with("local") {
                        String::new()
                    } else {
                        format!("https://open.spotify.com/playlist/{}", pl.id)
                    };
                    if !url.is_empty() {
                        ctx.copy_text(url);
                        self.toast("Ссылка на плейлист скопирована");
                    }
                }
            }
        }
        if close {
            self.pl_menu = None;
        }
    }

    /// Правый клик по треку: меню действий, как в Spotify, но без лишнего
    /// (играть, в очередь, в плейлист, в любимые, копировать ссылку).
    fn track_menu_ui(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.track_menu.clone() else {
            return;
        };
        enum Act {
            Play,
            PlayNext,
            Queue,
            Playlists,
            Back,
            Like,
            Copy,
            AddTo(String, String),
            RemoveFromQueue,
            ClearQueue,
            RemoveFromPlaylist(String),
        }
        let track = menu.track.clone();
        let liked = self.liked.contains(&track.uri);
        // Если мы внутри плейлиста — предложим убрать трек из него и не будем
        // предлагать добавить в тот же плейлист (он там и так есть).
        let cur_playlist: Option<(String, String)> = match &self.view {
            View::Playlist(id, name) if id != "local" && !id.starts_with("local") => {
                Some((id.clone(), name.clone()))
            }
            _ => None,
        };
        let playlists: Vec<(String, String)> = self
            .playlists
            .iter()
            .filter(|p| !p.id.is_empty() && p.id != "local")
            .filter(|p| {
                cur_playlist
                    .as_ref()
                    .map(|(cid, _)| &p.id != cid)
                    .unwrap_or(true)
            })
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let mut act: Option<Act> = None;

        let area = egui::Area::new(egui::Id::new("track_ctx_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.pos)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(menu_panel())
                    .stroke(Stroke::new(1.0_f32, stroke_col()))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(6, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(236.0);
                        ui.set_max_width(236.0);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if menu.playlists {
                            let (hrect, hresp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 30.0),
                                Sense::click(),
                            );
                            let hresp = hresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if hresp.hovered() {
                                ui.painter().rect_filled(
                                    hrect,
                                    CornerRadius::same(7),
                                    card_hover(),
                                );
                            }
                            ui.painter().text(
                                egui::pos2(hrect.left() + 14.0, hrect.center().y),
                                Align2::LEFT_CENTER,
                                "‹  Назад",
                                FontId::proportional(12.8),
                                txt(),
                            );
                            ui.painter().text(
                                egui::pos2(hrect.right() - 10.0, hrect.center().y),
                                Align2::RIGHT_CENTER,
                                "В плейлист",
                                FontId::proportional(11.0),
                                muted(),
                            );
                            if hresp.clicked() {
                                act = Some(Act::Back);
                            }
                            menu_sep(ui);
                            if playlists.is_empty() {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(if cur_playlist.is_some() {
                                        "Других плейлистов нет"
                                    } else {
                                        "Плейлистов пока нет"
                                    })
                                        .size(12.0)
                                        .color(muted()),
                                );
                                ui.add_space(4.0);
                            } else {
                                egui::ScrollArea::vertical()
                                    .max_height(300.0)
                                    .id_salt("track_ctx_pl_scroll")
                                    .show(ui, |ui| {
                                        for (id, name) in &playlists {
                                            if menu_item(ui, "", name, false) {
                                                act = Some(Act::AddTo(id.clone(), name.clone()));
                                            }
                                        }
                                    });
                            }
                        } else {
                            if menu_item(ui, "▶", "Играть", false) {
                                act = Some(Act::Play);
                            }
                            if menu_item(ui, "⏭", "Играть следующим", false) {
                                act = Some(Act::PlayNext);
                            }
                            if menu_item(ui, "+", "Добавить в очередь", false) {
                                act = Some(Act::Queue);
                            }
                            if menu_item(ui, "+", "Добавить в плейлист", true) {
                                act = Some(Act::Playlists);
                            }
                            if let Some((pid, _)) = &cur_playlist {
                                // Локальные файлы Spotify не умеет убирать по URI.
                                if !track.uri.starts_with("spotify:local:")
                                    && menu_item(ui, "✕", "Убрать из плейлиста", false)
                                {
                                    act = Some(Act::RemoveFromPlaylist(pid.clone()));
                                }
                            }
                            if menu.queue_idx.is_some() {
                                if menu_item(ui, "✕", "Убрать из очереди", false) {
                                    act = Some(Act::RemoveFromQueue);
                                }
                                if menu_item(ui, "", "Очистить очередь", false) {
                                    act = Some(Act::ClearQueue);
                                }
                            }
                            menu_sep(ui);
                            if menu_item(
                                ui,
                                "♥",
                                if liked {
                                    "Убрать из любимых"
                                } else {
                                    "В любимые"
                                },
                                false,
                            ) {
                                act = Some(Act::Like);
                            }
                            menu_sep(ui);
                            if menu_item(ui, "", "Копировать ссылку", false) {
                                act = Some(Act::Copy);
                            }
                        }
                    });
            });

        let menu_rect = area.response.rect;
        let click_outside = ctx.input(|i| {
            i.pointer.any_click()
                && i.pointer
                    .interact_pos()
                    .map(|p| !menu_rect.contains(p))
                    .unwrap_or(false)
        });
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut close = escape
            || (click_outside && menu.opened.elapsed() >= Duration::from_millis(120));
        if let Some(a) = act {
            match a {
                Act::Play => {
                    close = true;
                    self.play_from(vec![track.clone()], 0);
                }
                Act::PlayNext => {
                    close = true;
                    self.play_next_local(&track);
                }
                Act::Queue => {
                    close = true;
                    if self.device_id.is_some() {
                        // Если очередь уже загружена (панель открывали),
                        // сразу показываем трек в конце списка; иначе просто
                        // просим Spotify — список подтянется при открытии.
                        if !self.queue.is_empty() || self.queue_local {
                            self.add_to_queue_local(&track);
                        }
                        if let Some(device) = self.device_id.clone() {
                            self.ctrl(api::Req::QueueTrack {
                                track: track.clone(),
                                device,
                            });
                        }
                    } else {
                        self.err = Some(
                            "Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite»"
                                .into(),
                        );
                    }
                }
                Act::Playlists => {
                    if let Some(m) = self.track_menu.as_mut() {
                        m.playlists = true;
                    }
                    close = false;
                }
                Act::Back => {
                    if let Some(m) = self.track_menu.as_mut() {
                        m.playlists = false;
                    }
                    close = false;
                }
                Act::Like => {
                    close = true;
                    self.req(api::Req::ToggleLike(track.uri.clone(), !liked));
                }
                Act::Copy => {
                    close = true;
                    let url = if let Some(id) = track.uri.strip_prefix("spotify:track:") {
                        format!("https://open.spotify.com/track/{id}")
                    } else {
                        track.uri.clone()
                    };
                    ctx.copy_text(url);
                    self.toast("Ссылка на трек скопирована");
                }
                Act::AddTo(id, name) => {
                    close = true;
                    self.req(api::Req::AddToPlaylist {
                        playlist_id: id,
                        playlist_name: name,
                        uri: track.uri.clone(),
                    });
                }
                Act::RemoveFromPlaylist(id) => {
                    close = true;
                    // Проверим, что всё ещё в том самом плейлисте.
                    if let View::Playlist(vid, name) = &self.view {
                        if *vid == id {
                            let name = name.clone();
                            self.req(api::Req::RemoveFromPlaylist {
                                playlist_id: id,
                                playlist_name: name,
                                uri: track.uri.clone(),
                            });
                        }
                    }
                }
                Act::RemoveFromQueue => {
                    close = true;
                    self.remove_from_queue(menu.queue_idx, &track.uri);
                }
                Act::ClearQueue => {
                    close = true;
                    self.clear_queue();
                }
            }
        }
        if close {
            self.track_menu = None;
        }
    }

    fn topbar(&mut self, ui: &mut egui::Ui) {
        // Пустые места панели тоже тащат окно (виджеты поверх получают клик первыми).
        self.drag_window(ui, "top_drag");
        ui.horizontal(|ui| {
            let back_scale = self.settings.back_scale.clamp(0.6, 1.8);
            if !self.history.is_empty() {
                let back_sz = 34.0 * back_scale;
                let back = egui::Button::new(
                    RichText::new("←").size(16.0 * back_scale).color(txt()),
                )
                .fill(card())
                .corner_radius(8)
                .min_size(Vec2::splat(back_sz));
                if ui
                    .add(back)
                    .on_hover_text("Назад")
                    .clicked()
                {
                    self.go_back();
                }
                ui.add_space(8.0 * back_scale);
            }
            ui.add_space(2.0);
            let stage = is_stage(&self.view);
            let clock_scale = self.settings.clock_scale.clamp(0.6, 1.8);
            // На витринах часы живут на самом экране, в верхней панели не дублируем.
            let clock_here = self.settings.clock
                && self.settings.clock_pos == ClockPos::TopRight
                && !stage;
            // Справа живут кружки окна и часы с именем — оставляем для них место.
            let upd_pill = matches!(
                self.upd_state,
                UpdState::Available(_) | UpdState::Downloading(_) | UpdState::Ready(..)
            );
            let clock_reserve = if clock_here {
                150.0 * clock_scale + 190.0
            } else {
                220.0
            };
            let reserve = clock_reserve
                + 84.0
                + 44.0
                + if upd_pill { 170.0 } else { 0.0 };
            let search_scale = self.settings.search_scale.clamp(0.6, 1.8);
            let search_h = 36.0 * search_scale;
            let resp = ui.add_sized(
                [(ui.available_width() - reserve).max(120.0), search_h],
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Поиск треков…")
                    .font(FontId::proportional(14.0 * search_scale))
                    .margin(Vec2::new(12.0 * search_scale, 8.0 * search_scale)),
            );
            if resp.changed() {
                // Не дёргаем Spotify на каждую букву — ищем, когда ввод затих.
                self.search_due = Some(Instant::now());
            }
            let enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter {
                self.search_due = None;
                self.fire_search();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // «Светофор» в правом верхнем углу — появляется при наведении наверх.
                let (bar, _) = ui.allocate_exact_size(Vec2::new(84.0, 36.0), Sense::hover());
                let a = self.title_alpha.clamp(0.0, 1.0);
                if a > 0.01 {
                    let tint = |c: egui::Color32| {
                        egui::Color32::from_rgba_unmultiplied(
                            c.r(),
                            c.g(),
                            c.b(),
                            (255.0 * a) as u8,
                        )
                    };
                    let glyph_col = egui::Color32::from_rgba_unmultiplied(
                        0x3a,
                        0x22,
                        0x1e,
                        (200.0 * a) as u8,
                    );
                    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    let dots = [
                        // Жёлтый — разворот на весь экран, зелёный — сворачивание.
                        (egui::Color32::from_rgb(0x28, 0xc8, 0x40), "–"),
                        (egui::Color32::from_rgb(0xfe, 0xbc, 0x2e), "+"),
                        (egui::Color32::from_rgb(0xff, 0x5f, 0x57), "×"),
                    ];
                    for (i, (col, glyph)) in dots.iter().enumerate() {
                        let center = egui::pos2(
                            bar.right() - 16.0 - (2 - i) as f32 * 20.0,
                            bar.center().y,
                        );
                        let rect = Rect::from_center_size(center, Vec2::splat(18.0));
                        let resp =
                            ui.interact(rect, egui::Id::new(("traffic", i)), Sense::click());
                        ui.painter().circle_filled(center, 6.0, tint(*col));
                        if resp.hovered() {
                            ui.painter().text(
                                center,
                                Align2::CENTER_CENTER,
                                glyph,
                                FontId::proportional(11.0),
                                glyph_col,
                            );
                        }
                        if resp.clicked() {
                            ui.ctx().send_viewport_cmd(match i {
                                0 => egui::ViewportCommand::Minimized(true),
                                1 => egui::ViewportCommand::Maximized(!maximized),
                                _ => egui::ViewportCommand::Close,
                            });
                        }
                    }
                }
                ui.add_space(6.0);
                if clock_here {
                    let (r, _) = ui.allocate_exact_size(
                        Vec2::new(128.0 * clock_scale, 36.0 * clock_scale),
                        Sense::hover(),
                    );
                    paint_clock(
                        ui.painter(),
                        r,
                        egui::Align::Max,
                        17.0 * clock_scale,
                        9.5 * clock_scale,
                        false,
                        true,
                    );
                    ui.add_space(10.0);
                }
                ui.label(RichText::new(&self.profile.name).size(13.0).color(muted()));
                ui.add_space(6.0);
                // Обновление: компактная кнопка в верхней панели, ведёт в настройки.
                match &self.upd_state {
                    UpdState::Available(rel) => {
                        let label = format!("Обновление v{}", rel.version);
                        if upd_button(ui, &label, true)
                            .on_hover_text("Открыть настройки и скачать обновление")
                            .clicked()
                        {
                            self.navigate(View::Settings);
                        }
                        ui.add_space(4.0);
                    }
                    UpdState::Downloading(_) => {
                        ui.label(RichText::new("Загрузка обновления…").size(12.0).color(accent()));
                        ui.add_space(6.0);
                    }
                    UpdState::Ready(rel, _) => {
                        let label = format!("Обновить до v{}", rel.version);
                        if upd_button(ui, &label, true)
                            .on_hover_text("Открыть настройки и перезапустить плеер")
                            .clicked()
                        {
                            self.navigate(View::Settings);
                        }
                        ui.add_space(4.0);
                    }
                    _ => {}
                }
                // Звоночек: новые релизы. Страница «Что нового» переехала
                // вниз настроек.
                let bell_sz = 30.0 * self.settings.bell_scale.clamp(0.6, 1.8);
                let bell = icon_btn_state(ui, bell_sz, Icon::Bell, self.bell_open)
                    .on_hover_text("Новые релизы");
                self.bell_btn_rect = Some(bell.rect);
                if bell.clicked() {
                    self.bell_open = !self.bell_open;
                    if self.bell_open {
                        self.refresh_new_releases();
                    }
                }
            });
        });
    }

    fn fire_search(&mut self) {
        let q = self.search.trim().to_string();
        if q.is_empty() {
            return;
        }
        if q == self.last_query && !self.tracks.is_empty() {
            return;
        }
        self.last_query = q.clone();
        self.navigate(View::Search);
        self.loading = true;
        self.tracks.clear();
        self.err = None;
        self.sreq(api::Req::Search(q));
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        // Узкая панель — только крупные обложки (без названий).
        let compact = self.settings.compact_side || self.settings.sidebar_w < 165.0;
        let mut go: Option<View> = None;
        let mut pin_toggle: Option<String> = None;
        let mut create_pl = false;

        ui.add_space(12.0);
        // Логотип кликабелен по всей ширине строки и возвращает на главную.
        // В узком режиме прячем подпись только тогда, когда она реально не влезает.
        let logo_scale = self.settings.logo_scale.clamp(0.6, 1.8);
        let (logo_rect, logo) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 38.0 * logo_scale),
            Sense::click(),
        );
        let icon_sz = 34.0 * logo_scale;
        let show_text = !(compact && ui.available_width() < 120.0 * logo_scale);
        let icon_left = if show_text {
            logo_rect.left()
        } else {
            logo_rect.center().x - icon_sz / 2.0
        };
        let icon_rect = Rect::from_min_size(
            egui::pos2(icon_left, logo_rect.center().y - icon_sz / 2.0),
            Vec2::splat(icon_sz),
        );
        paint_brand(ui.painter(), icon_rect, logo.hovered());
        if show_text {
            ui.painter().text(
                egui::pos2(icon_rect.right() + 8.0 * logo_scale, logo_rect.center().y),
                Align2::LEFT_CENTER,
                "spotylite",
                FontId::proportional(19.0 * logo_scale),
                if logo.hovered() { txt() } else { accent() },
            );
        }
        if logo
            .on_hover_text("На главную")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            go = Some(View::Home);
        }
        ui.add_space(14.0);

        let nav_liked_scale = self.settings.nav_liked_scale.clamp(0.6, 1.8);
        let nav_settings_scale = self.settings.nav_settings_scale.clamp(0.6, 1.8);
        let nav_items = [
            ("♥", "Любимые треки", View::Liked, nav_liked_scale),
            ("⚙", "Настройки", View::Settings, nav_settings_scale),
        ];
        for (icon, text, target, sc) in nav_items {
            let active = self.view == target;
            let (rect, resp) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 38.0 * sc),
                Sense::click(),
            );
            let p = ui.painter();
            if active {
                p.rect_filled(rect, CornerRadius::same(8), card());
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(8), row_hover());
            }
            let col = if active { txt() } else { muted() };
            if compact {
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    icon,
                    FontId::proportional(16.0 * sc),
                    col,
                );
            } else {
                p.text(
                    egui::pos2(rect.left() + 21.0 * sc, rect.center().y),
                    Align2::CENTER_CENTER,
                    icon,
                    FontId::proportional(15.0 * sc),
                    col,
                );
                p.text(
                    egui::pos2(rect.left() + 40.0 * sc, rect.center().y),
                    Align2::LEFT_CENTER,
                    text,
                    FontId::proportional(14.0 * sc),
                    col,
                );
            }
            if resp.clicked() {
                go = Some(target);
            }
        }

        let playlists = self.playlists.clone();
        let pinned_ids = self.settings.pinned.clone();
        let is_pinned = |id: &str| pinned_ids.iter().any(|x| x == id);
        let favorites: Vec<api::Playlist> = playlists
            .iter()
            .filter(|p| is_pinned(&p.id))
            .cloned()
            .collect();
        let show_favs = self.settings.show_favorites;
        let mut rows: Vec<api::Playlist> = Vec::new();
        if compact {
            rows.extend(favorites.iter().cloned());
            rows.extend(playlists.iter().filter(|p| !is_pinned(&p.id)).cloned());
        } else {
            if show_favs {
                rows.extend(favorites.iter().cloned());
            }
            rows.extend(playlists.iter().cloned());
        }

        ui.add_space(12.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(if compact { "pl_covers" } else { "pl_scroll" })
            .show(ui, |ui| {
                if compact {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    if ui
                        .add(
                            egui::Button::new(RichText::new("+").size(15.0).color(txt()))
                                .fill(card())
                                .corner_radius(8)
                                .min_size(Vec2::new(28.0, 24.0)),
                        )
                        .on_hover_text("Создать плейлист")
                        .clicked()
                    {
                        create_pl = true;
                    }
                    for pl in &rows {
                        let active = matches!(&self.view, View::Playlist(id, _) if *id == pl.id);
                        let (open, pin) =
                            self.side_playlist_row(ui, pl, active, is_pinned(&pl.id), true);
                        if open {
                            go = Some(View::Playlist(pl.id.clone(), pl.name.clone()));
                        }
                        if pin {
                            pin_toggle = Some(pl.id.clone());
                        }
                    }
                    return;
                }

                if show_favs && !favorites.is_empty() {
                    ui.label(RichText::new("ИЗБРАННОЕ").size(11.0).strong().color(muted()));
                    ui.add_space(6.0);
                    for pl in &favorites {
                        let active = matches!(&self.view, View::Playlist(id, _) if *id == pl.id);
                        let (open, pin) = self.side_playlist_row(ui, pl, active, true, false);
                        if open {
                            go = Some(View::Playlist(pl.id.clone(), pl.name.clone()));
                        }
                        if pin {
                            pin_toggle = Some(pl.id.clone());
                        }
                    }
                    ui.add_space(16.0);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("ПЛЕЙЛИСТЫ").size(11.0).strong().color(muted()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("+").size(14.0).color(txt()))
                                    .fill(card())
                                    .corner_radius(6)
                                    .min_size(Vec2::new(22.0, 20.0)),
                            )
                            .on_hover_text("Создать плейлист")
                            .clicked()
                        {
                            create_pl = true;
                        }
                    });
                });
                ui.add_space(6.0);
                if playlists.is_empty() {
                    ui.label(RichText::new("Пока пусто").size(12.0).color(muted()));
                }
                for pl in &playlists {
                    let active = matches!(&self.view, View::Playlist(id, _) if *id == pl.id);
                    let (open, pin) =
                        self.side_playlist_row(ui, pl, active, is_pinned(&pl.id), false);
                    if open {
                        go = Some(View::Playlist(pl.id.clone(), pl.name.clone()));
                    }
                    if pin {
                        pin_toggle = Some(pl.id.clone());
                    }
                }
            });

        // Отпустили кнопку — перетаскивание закончено: запоминаем порядок.
        if self.dragging.is_some() && ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
            self.dragging = None;
            self.settings.order = self.playlists.iter().map(|p| p.id.clone()).collect();
            self.settings_dirty = Some(Instant::now());
        }

        if let Some(id) = pin_toggle {
            if let Some(pos) = self.settings.pinned.iter().position(|x| x == &id) {
                self.settings.pinned.remove(pos);
            } else {
                self.settings.pinned.push(id);
            }
            self.settings_dirty = Some(Instant::now());
        }
        if create_pl {
            self.pl_name.clear();
            self.pl_desc.clear();
            self.pl_private = true;
            self.pl_err = None;
            self.pl_edit_id = None;
            self.pl_dialog = true;
        }
        if let Some(v) = go {
            self.navigate(v);
        }
    }

    /// Плейлист в левой панели. Возвращает (открыть, переключить избранное).
    fn side_playlist_row(
        &mut self,
        ui: &mut egui::Ui,
        pl: &api::Playlist,
        active: bool,
        pinned: bool,
        compact: bool,
    ) -> (bool, bool) {
        self.want_image(pl.image.clone());
        if compact {
            // Крупная обложка без подписи — название во всплывающей подсказке.
            // Размер задаётся в настройках, но не шире самой панели.
            let inner = ui.available_width();
            let sz = inner.min(self.settings.cover_sz.clamp(10.0, 220.0));
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(inner, sz + 4.0), Sense::click_and_drag());
            let img = Rect::from_center_size(
                egui::pos2(rect.center().x, rect.top() + sz / 2.0),
                Vec2::splat(sz),
            );
            let radius = (sz * 0.075).clamp(2.0, 10.0);
            // Звёздочка «в избранное» в правом верхнем углу обложки.
            let sr = (sz * 0.12).clamp(4.0, 10.0);
            let sp = egui::pos2(img.right() - sr - 2.0, img.top() + sr + 2.0);
            let show_star = sz >= 18.0;
            let hit = Rect::from_center_size(sp, Vec2::splat((sr * 2.0 + 8.0).max(18.0)));
            let sresp = show_star.then(|| {
                ui.interact(hit, ui.id().with(("pin", pl.id.as_str())), Sense::click())
                    .on_hover_text(if pinned {
                        "Убрать из избранного"
                    } else {
                        "Добавить в избранное"
                    })
            });
            let tex_id = pl
                .image
                .as_deref()
                .and_then(|u| self.tex(u))
                .map(|t| t.id());
            let p = ui.painter();
            match tex_id {
                Some(tex) => {
                    p.image(tex, img, uv_full(), Color32::WHITE);
                }
                None => {
                    p.rect_filled(img, CornerRadius::same(radius as u8), card_hover());
                    let letter: String = pl.name.chars().take(1).collect();
                    p.text(
                        img.center(),
                        Align2::CENTER_CENTER,
                        letter,
                        FontId::proportional((sz * 0.42).clamp(6.0, 30.0)),
                        muted(),
                    );
                }
            }
            if active {
                p.rect_stroke(
                    img,
                    CornerRadius::same(radius as u8),
                    Stroke::new((sz * 0.05).clamp(1.0, 2.0), accent()),
                    egui::StrokeKind::Inside,
                );
            } else if resp.hovered() {
                p.rect_stroke(
                    img,
                    CornerRadius::same(radius as u8),
                    Stroke::new(1.0_f32, muted()),
                    egui::StrokeKind::Inside,
                );
            }
            // Звёздочка видна всегда: серая — можно добавить, зелёная — уже в избранном.
            let star_clicked = sresp.as_ref().is_some_and(|r| r.clicked());
            if let Some(s) = &sresp {
                let star_col = if pinned {
                    accent()
                } else if s.hovered() {
                    txt()
                } else {
                    txt()
                };
                p.circle_filled(sp, sr, with_alpha(sidebar(), 205));
                p.text(
                    sp,
                    Align2::CENTER_CENTER,
                    if pinned { "★" } else { "☆" },
                    FontId::proportional((sr * 1.45).clamp(6.0, 15.0)),
                    star_col,
                );
            }
            self.drag_row(&resp, &pl.id);
            if resp.secondary_clicked() {
                self.open_pl_menu(ui.ctx(), pl);
                return (false, false);
            }
            let resp = resp.on_hover_text(&pl.name);
            (resp.clicked() && !star_clicked, star_clicked)
        } else {
            let (rect, resp) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 34.0),
                Sense::click_and_drag(),
            );
            let star = Rect::from_center_size(
                egui::pos2(rect.right() - 16.0, rect.center().y),
                Vec2::splat(24.0),
            );
            let sresp = ui
                .interact(star, ui.id().with(("pin", pl.id.as_str())), Sense::click())
                .on_hover_text(if pinned {
                    "Убрать из избранного"
                } else {
                    "Добавить в избранное"
                });
            let p = ui.painter();
            // Пока строку тянут, подсветка остаётся включённой.
            let dragging = self.dragging.as_deref() == Some(pl.id.as_str());
            if active || resp.hovered() || dragging {
                p.rect_filled(rect, CornerRadius::same(6), card());
            }
            if dragging {
                p.rect_stroke(
                    rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0_f32, accent()),
                    egui::StrokeKind::Inside,
                );
            }
            // мини-обложка плейлиста слева от названия
            let icon = Rect::from_min_size(
                egui::pos2(rect.left() + 8.0, rect.center().y - 9.0),
                Vec2::splat(18.0),
            );
            let tex_id = pl
                .image
                .as_deref()
                .and_then(|u| self.tex(u))
                .map(|t| t.id());
            match tex_id {
                Some(tex) => p.image(tex, icon, uv_full(), Color32::WHITE),
                None => p.rect_filled(icon, CornerRadius::same(4), card_hover()),
            };
            let tp = p.with_clip_rect(Rect::from_min_max(
                egui::pos2(icon.right() + 8.0, rect.top()),
                egui::pos2(star.left() - 4.0, rect.bottom()),
            ));
            tp.text(
                egui::pos2(icon.right() + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                &pl.name,
                FontId::proportional(13.5),
                if active { txt() } else { muted() },
            );
            // Звёздочка видна всегда: серая — добавить, зелёная — убрать.
            if sresp.hovered() && !pinned {
                p.circle_filled(star.center(), 11.0, card_hover());
            }
            p.text(
                star.center(),
                Align2::CENTER_CENTER,
                if pinned { "★" } else { "☆" },
                FontId::proportional(14.0),
                if pinned {
                    accent()
                } else if sresp.hovered() {
                    txt()
                } else {
                    muted()
                },
            );
            self.drag_row(&resp, &pl.id);
            if resp.secondary_clicked() {
                self.open_pl_menu(ui.ctx(), pl);
                return (false, false);
            }
            (resp.clicked() && !sresp.clicked(), sresp.clicked())
        }
    }

    /// Перетаскивание плейлиста мышью: запоминаем, какую строку тянут, и при
    /// наведении на другую строку меняем их местами сразу, на ходу.
    fn drag_row(&mut self, resp: &egui::Response, id: &str) {
        if resp.drag_started() {
            self.dragging = Some(id.to_string());
            return;
        }
        let Some(drag_id) = self.dragging.clone() else {
            return;
        };
        if drag_id == id || !resp.contains_pointer() {
            return;
        }
        if let (Some(from), Some(to)) = (
            self.playlists.iter().position(|x| x.id == drag_id),
            self.playlists.iter().position(|x| x.id == id),
        ) {
            self.playlists.swap(from, to);
        }
    }

    fn content(&mut self, ui: &mut egui::Ui) {
        // Страницы исполнителя и релиза рисуют собственную шапку.
        if matches!(self.view, View::Artist(..)) {
            self.artist_page(ui);
            return;
        }
        if matches!(self.view, View::Album(..)) {
            self.album_page(ui);
            return;
        }
        if matches!(self.view, View::Settings) {
            self.settings_page(ui);
            return;
        }
        if matches!(self.view, View::New) {
            self.new_page(ui);
            return;
        }
        if is_stage(&self.view) {
            // Плавное проявление при переходе между витринами: новый экран
            // мягко проявляется из фона за ~0,3 с (ease-out).
            let t = self.stage_anim.clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - t).powi(3);
            ui.multiply_opacity(e);
            if matches!(self.view, View::NowPlaying) {
                self.now_playing_page(ui);
            } else if matches!(self.view, View::Poster) {
                self.poster_page(ui);
            } else {
                self.waves_page(ui);
            }
            return;
        }
        let (title, subtitle) = match &self.view {
            View::Home => ("Главная".to_string(), "Выбери плейлист в списке слева".to_string()),
            View::Search => (
                if self.search.trim().is_empty() { "Поиск".into() } else { format!("Поиск: {}", self.search.trim()) },
                format!("{} результатов", self.tracks.len()),
            ),
            View::Liked => ("Любимые треки".to_string(), format!("{} треков", self.tracks.len())),
            View::Playlist(_, name) => (name.clone(), format!("{} треков", self.tracks.len())),
            View::Artist(..)
            | View::Album(..)
            | View::Settings
            | View::New
            | View::NowPlaying
            | View::Poster
            | View::Waves => (String::new(), String::new()),
        };
        let in_playlist = matches!(self.view, View::Playlist(..) | View::Liked);
        let subtitle = if in_playlist && !self.pl_search.trim().is_empty() {
            let q = self.pl_search.trim().to_lowercase();
            let n = self
                .tracks
                .iter()
                .filter(|t| self.settings.explicit || !t.explicit)
                .filter(|t| self.track_matches(t, &q))
                .count();
            format!("найдено {n} из {}", self.tracks.len())
        } else {
            subtitle
        };

        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(26.0).strong().color(txt()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.tracks.is_empty() && !matches!(self.view, View::Home) {
                    let b = egui::Button::new(
                        RichText::new("▶  Играть всё").size(13.0).strong().color(on_accent()),
                    )
                    .fill(accent())
                    .min_size(Vec2::new(130.0, 32.0));
                    if ui.add(b).clicked() {
                        let list = self.sorted_list();
                        self.play_from(list, 0);
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(subtitle).size(12.5).color(muted()));
            if !matches!(self.view, View::Home) && self.tracks.len() > 1 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(if self.sort_desc { "↓" } else { "↑" })
                                    .size(13.0)
                                    .color(txt()),
                            )
                            .fill(card())
                            .corner_radius(6)
                            .min_size(Vec2::new(26.0, 22.0)),
                        )
                        .on_hover_text(if self.sort_desc {
                            "По убыванию — нажми для возрастания"
                        } else {
                            "По возрастанию — нажми для убывания"
                        })
                        .clicked()
                    {
                        if self.sort == SortMode::Default {
                            self.sort = SortMode::Title;
                        }
                        self.sort_desc = !self.sort_desc;
                        self.store_sort();
                    }
                    ui.add_space(4.0);
                    egui::ComboBox::from_id_salt("sort_mode")
                        .selected_text(RichText::new(self.sort.label()).size(12.5).color(txt()))
                        .width(128.0)
                        .show_ui(ui, |ui| {
                            for m in SortMode::all() {
                                if ui.selectable_label(self.sort == m, m.label()).clicked() {
                                    self.sort = m;
                                    self.sort_desc = false;
                                    self.store_sort();
                                }
                            }
                        });
                    ui.add_space(2.0);
                    ui.label(RichText::new("Сортировка:").size(12.0).color(muted()))
                        .on_hover_text("Порядок списка; на воспроизведение влияет сразу");
                });
            }
        });
        if in_playlist {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let w = ui.available_width().min(320.0);
                ui.add_sized(
                    [w, 27.0],
                    egui::TextEdit::singleline(&mut self.pl_search)
                        .hint_text("Поиск в плейлисте: название, исполнитель, альбом…")
                        .margin(Vec2::new(10.0, 4.0)),
                );
                if !self.pl_search.is_empty() {
                    if ui
                        .small_button("×")
                        .on_hover_text("Сбросить фильтр")
                        .clicked()
                    {
                        self.pl_search.clear();
                    }
                    let q = self.pl_search.trim().to_lowercase();
                    let n = self
                        .tracks
                        .iter()
                        .filter(|t| self.settings.explicit || !t.explicit)
                        .filter(|t| self.track_matches(t, &q))
                        .count();
                    ui.label(
                        RichText::new(format!("{n} из {}", self.tracks.len()))
                            .size(11.5)
                            .color(muted()),
                    );
                }
            });
        }
        ui.add_space(8.0);

        self.err_banner(ui);

        if matches!(self.view, View::Home) {
            self.home(ui);
            return;
        }
        if self.loading && self.tracks.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.spinner());
            return;
        }
        if self.tracks.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let msg = if matches!(self.view, View::Search) {
                    "Ничего не найдено. Попробуй другой запрос."
                } else {
                    "Пока пусто"
                };
                ui.label(RichText::new(msg).size(15.0).color(muted()));
            });
            return;
        }

        let list = self.sorted_list();
        let mut clicked: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("tracks")
            .show_rows(ui, 54.0, list.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 2.0;
                // Рисуем только видимые строки: на 3000+ треках это ещё и
                // заметно быстрее, и обложки грузятся по мере прокрутки.
                for i in range {
                    if self.track_row(ui, i, &list[i]) {
                        clicked = Some(i);
                    }
                }
            });
        if let Some(i) = clicked {
            let l = self.sorted_list();
            self.play_from(l, i);
        }
    }

    /// Баннер ошибки с крестиком — общий для всех экранов.
    fn err_banner(&mut self, ui: &mut egui::Ui) {
        let Some(e) = self.err.clone() else {
            return;
        };
        let mut clear = false;
        ui.horizontal(|ui| {
            // Текст ошибки бывает длинным: обрезаем его по ширине панели,
            // иначе строка растягивает контент и ломает вёрстку ниже
            // (уезжают лайки и время в списке треков).
            let w = (ui.available_width() - 42.0).max(120.0);
            let lbl = ui.add_sized(
                [w, 20.0],
                egui::Label::new(
                    RichText::new(format!("⚠ {e}"))
                        .size(12.5)
                        .color(danger_col()),
                )
                .truncate()
                .selectable(false),
            );
            lbl.on_hover_text(e.as_str());
            if ui.small_button("×").clicked() {
                clear = true;
            }
        });
        if clear {
            self.err = None;
        }
        ui.add_space(4.0);
    }

    /// Список треков текущего экрана (виртуализированный).
    fn track_list(&mut self, ui: &mut egui::Ui) {
        // У каждого экрана своя позиция прокрутки: иначе, открыв релиз со
        // страницы исполнителя, список начинается с середины.
        let salt = match &self.view {
            View::Playlist(id, _) => format!("tracks-pl-{id}"),
            View::Album(id, _) => format!("tracks-al-{id}"),
            View::Liked => "tracks-liked".to_string(),
            View::Search => "tracks-search".to_string(),
            _ => "tracks".to_string(),
        };
        let list = self.sorted_list();
        let mut clicked: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(salt)
            .show_rows(ui, 54.0, list.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for i in range {
                    if self.track_row(ui, i, &list[i]) {
                        clicked = Some(i);
                    }
                }
            });
        if let Some(i) = clicked {
            let l = self.sorted_list();
            self.play_from(l, i);
        }
    }

    /// Страница исполнителя: шапка с фото и слушателями, популярные треки
    /// и сетка релизов. Треки релизов грузятся только после клика по ним.
    fn artist_page(&mut self, ui: &mut egui::Ui) {
        let (id, name) = match &self.view {
            View::Artist(id, name) => (id.clone(), name.clone()),
            _ => return,
        };
        self.err_banner(ui);
        let Some(info) = self.artist.clone().filter(|a| a.id == id) else {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("Загружаем «{name}»…"))
                        .size(14.0)
                        .color(muted()),
                );
            });
            return;
        };
        self.want_image(info.image.clone());

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(("artist", id.clone()))
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let (img_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(152.0), Sense::hover());
                    let tex_id = info
                        .image
                        .as_deref()
                        .and_then(|u| self.tex(u))
                        .map(|t| t.id());
                    match tex_id {
                        Some(tex) => {
                            ui.painter().image(
                                tex,
                                img_rect,
                                uv_full(),
                                Color32::WHITE,
                            );
                        }
                        None => {
                            ui.painter().rect_filled(
                                img_rect,
                                CornerRadius::same(10),
                                card_hover(),
                            );
                            let letter: String = info.name.chars().take(1).collect();
                            ui.painter().text(
                                img_rect.center(),
                                Align2::CENTER_CENTER,
                                letter,
                                FontId::proportional(56.0),
                                muted(),
                            );
                        }
                    };
                    ui.add_space(18.0);
                    ui.vertical(|ui| {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("ИСПОЛНИТЕЛЬ")
                                .size(11.0)
                                .strong()
                                .color(muted()),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(&info.name)
                                .size(32.0)
                                .strong()
                                .color(txt()),
                        );
                        ui.add_space(4.0);
                        if info.followers > 0 {
                            ui.label(
                                RichText::new(listeners_text(info.followers))
                                    .size(12.5)
                                    .color(muted()),
                            );
                        }
                        if !info.genres.is_empty() {
                            let genres: Vec<String> = info
                                .genres
                                .iter()
                                .map(|g| {
                                    let mut c = g.chars();
                                    match c.next() {
                                        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                                        None => String::new(),
                                    }
                                })
                                .collect();
                            ui.label(
                                RichText::new(genres.join(" · "))
                                    .size(12.0)
                                    .color(muted()),
                            );
                        }
                        ui.add_space(12.0);
                        let mut follow_click: Option<bool> = None;
                        ui.horizontal(|ui| {
                            if !info.top.is_empty() {
                                let b = egui::Button::new(
                                    RichText::new("▶  Играть")
                                        .size(13.0)
                                        .strong()
                                        .color(on_accent()),
                                )
                                .fill(accent())
                                .corner_radius(16)
                                .min_size(Vec2::new(112.0, 32.0));
                                if ui.add(b).clicked() {
                                    self.shuffle = ShuffleMode::Off;
                                    self.play_from(info.top.clone(), 0);
                                }
                            }
                            if !info.id.is_empty() {
                                let label = if info.following {
                                    "Отписаться"
                                } else {
                                    "Подписаться"
                                };
                                let fb = egui::Button::new(
                                    RichText::new(label)
                                        .size(12.5)
                                        .color(if info.following { muted() } else { txt() }),
                                )
                                .fill(card())
                                .stroke(Stroke::new(
                                    1.0_f32,
                                    if info.following {
                                        card_hover()
                                    } else {
                                        accent()
                                    },
                                ))
                                .corner_radius(16)
                                .min_size(Vec2::new(112.0, 32.0));
                                let resp = ui.add_enabled(!self.artist_follow_busy, fb);
                                let hint = if info.following {
                                    "Больше не следить за новостями исполнителя"
                                } else {
                                    "Новые релизы исполнителя появятся в звоночке"
                                };
                                if resp.on_hover_text(hint).clicked() {
                                    follow_click = Some(!info.following);
                                }
                            }
                        });
                        if let Some(follow) = follow_click {
                            self.toggle_follow(&info.id, follow);
                        }
                    });
                });

                if !info.online {
                    ui.add_space(10.0);
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(0x2a, 0x22, 0x10))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(
                                    "Spotify не отдаёт каталог из твоего региона — показано то, \
                                     что есть в твоей библиотеке. Включи VPN только для spotylite \
                                     (Per-App Proxy в Happ), чтобы видеть фото, всех слушателей и релизы.",
                                )
                                .size(11.5)
                                .color(Color32::from_rgb(0xf0, 0xd0, 0x80)),
                            );
                        });
                }

                if info.top.is_empty() && info.albums.is_empty() {
                    ui.add_space(18.0);
                    let msg = if info.online {
                        "Spotify не отдал треки и релизы этого исполнителя — возможно, \
                         приложение Spotify ограничивает каталог. Открой его треки из плейлиста \
                         или поиска."
                    } else {
                        "В твоей библиотеке нет треков этого исполнителя."
                    };
                    ui.label(RichText::new(msg).size(13.0).color(muted()));
                }

                if !info.top.is_empty() {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new("Популярные треки")
                            .size(16.0)
                            .strong()
                            .color(txt()),
                    );
                    ui.add_space(4.0);
                    let top = info.top.clone();
                    let mut clicked: Option<usize> = None;
                    for (i, t) in top.iter().enumerate() {
                        if self.track_row(ui, i, t) {
                            clicked = Some(i);
                        }
                    }
                    if let Some(i) = clicked {
                        self.play_from(top, i);
                    }
                }

                if !info.albums.is_empty() {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new("Релизы")
                            .size(16.0)
                            .strong()
                            .color(txt()),
                    );
                    ui.add_space(6.0);
                    let mut picked: Option<(String, String)> = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 12.0);
                        for al in &info.albums {
                            if self.album_card(ui, al) {
                                picked = Some((al.id.clone(), al.name.clone()));
                            }
                        }
                    });
                    if let Some((aid, aname)) = picked {
                        self.navigate(View::Album(aid, aname));
                    }
                }
                ui.add_space(20.0);
            });
    }

    /// Карточка релиза в сетке исполнителя.
    fn album_card(&mut self, ui: &mut egui::Ui, al: &api::Album) -> bool {
        self.want_image(al.image.clone());
        let w = 132.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 186.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(10), card());
        }
        let cover = Rect::from_min_size(
            egui::pos2(rect.left() + 4.0, rect.top() + 4.0),
            Vec2::splat(w - 8.0),
        );
        let tex_id = al
            .image
            .as_deref()
            .and_then(|u| self.tex(u))
            .map(|t| t.id());
        let p = ui.painter();
        match tex_id {
            Some(tex) => {
                p.image(tex, cover, uv_full(), Color32::WHITE);
            }
            None => {
                p.rect_filled(cover, CornerRadius::same(8), card_hover());
                let letter: String = al.name.chars().take(1).collect();
                p.text(
                    cover.center(),
                    Align2::CENTER_CENTER,
                    letter,
                    FontId::proportional(34.0),
                    muted(),
                );
            }
        }
        let mut name: String = al.name.chars().take(18).collect();
        if al.name.chars().count() > 18 {
            name.push('…');
        }
        p.text(
            egui::pos2(rect.left() + 6.0, cover.bottom() + 10.0),
            Align2::LEFT_TOP,
            name,
            FontId::proportional(12.5),
            txt(),
        );
        let mut meta = Vec::new();
        if let Some(y) = al.year {
            meta.push(y.to_string());
        }
        if !al.kind.is_empty() {
            meta.push(al.kind.clone());
        }
        p.text(
            egui::pos2(rect.left() + 6.0, cover.bottom() + 28.0),
            Align2::LEFT_TOP,
            meta.join(" • "),
            FontId::proportional(10.5),
            muted(),
        );
        let clicked = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        clicked
    }

    /// Страница релиза: обложка, название, исполнитель и треки.
    /// Треки запрашиваются только при открытии — в списке исполнителя
    /// их нет.
    fn album_page(&mut self, ui: &mut egui::Ui) {
        let (id, name) = match &self.view {
            View::Album(id, name) => (id.clone(), name.clone()),
            _ => return,
        };
        self.err_banner(ui);
        let first = self.tracks.first().cloned();
        // Если релиз открыт из звоночка, шапка известна и без загрузки треков.
        let relmeta = self.album_release.clone().filter(|m| {
            (!m.album_id.is_empty() && m.album_id == id)
                || (id.is_empty() && m.name.eq_ignore_ascii_case(&name))
        });
        let cover = first
            .as_ref()
            .and_then(|t| t.image_big.clone().or_else(|| t.image.clone()))
            .or_else(|| relmeta.as_ref().and_then(|m| m.image.clone()));
        if let Some(u) = cover.clone() {
            self.want_image(Some(u));
        }
        let header_artists: Vec<(String, String)> = if let Some(t) = &first {
            t.artist_list()
        } else if let Some(m) = &relmeta {
            let raw = if m.artists.trim().is_empty() {
                &m.artist
            } else {
                &m.artists
            };
            raw.split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let aid = if !m.artist_id.is_empty()
                        && s.eq_ignore_ascii_case(m.artist.trim())
                    {
                        m.artist_id.clone()
                    } else {
                        String::new()
                    };
                    (s.to_string(), aid)
                })
                .collect()
        } else {
            Vec::new()
        };
        let header_year = first
            .as_ref()
            .and_then(|t| t.release_year)
            .or_else(|| relmeta.as_ref().and_then(|m| m.year))
            .or_else(|| {
                relmeta
                    .as_ref()
                    .and_then(|m| m.date.get(..4))
                    .and_then(|y| y.parse::<u16>().ok())
            });
        let mut open_artist: Option<(String, String)> = None;

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let (img_rect, _) = ui.allocate_exact_size(Vec2::splat(120.0), Sense::hover());
            let tex_id = cover.as_deref().and_then(|u| self.tex(u)).map(|t| t.id());
            match tex_id {
                Some(tex) => ui.painter().image(tex, img_rect, uv_full(), Color32::WHITE),
                None => ui
                    .painter()
                    .rect_filled(img_rect, CornerRadius::same(8), card_hover()),
            };
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.add_space(8.0);
                let eyebrow = relmeta
                    .as_ref()
                    .map(|m| m.kind.trim())
                    .filter(|k| !k.is_empty())
                    .map(|k| k.to_uppercase())
                    .unwrap_or_else(|| "РЕЛИЗ".to_string());
                ui.label(RichText::new(eyebrow).size(11.0).strong().color(muted()));
                ui.add_space(2.0);
                ui.label(RichText::new(&name).size(26.0).strong().color(txt()));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let mut meta: Vec<String> = Vec::new();
                    if !header_artists.is_empty() {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (ai, (aname, aid)) in header_artists.iter().enumerate() {
                            if ai > 0 {
                                ui.label(RichText::new(",").size(12.5).color(muted()));
                            }
                            let a = ui.add(
                                egui::Label::new(
                                    RichText::new(aname).size(12.5).color(muted()),
                                )
                                .sense(Sense::click()),
                            );
                            if a
                                .on_hover_text("Открыть исполнителя")
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                open_artist = Some((aid.clone(), aname.clone()));
                            }
                        }
                        ui.add_space(4.0);
                    }
                    if let Some(y) = header_year {
                        meta.push(y.to_string());
                    }
                    meta.push(format!("{} треков", self.tracks.len()));
                    ui.label(
                        RichText::new(format!("• {}", meta.join(" • ")))
                            .size(12.5)
                            .color(muted()),
                    );
                });
                ui.add_space(10.0);
                if !self.tracks.is_empty() {
                    let b = egui::Button::new(
                        RichText::new("▶  Играть всё")
                            .size(13.0)
                            .strong()
                            .color(on_accent()),
                    )
                    .fill(accent())
                    .corner_radius(16)
                    .min_size(Vec2::new(130.0, 32.0));
                    if ui.add(b).clicked() {
                        self.shuffle = ShuffleMode::Off;
                        let list = self.sorted_list();
                        self.play_from(list, 0);
                    }
                }
            });
        });
        ui.add_space(10.0);

        if let Some((aid, aname)) = open_artist {
            if !aname.is_empty() {
                self.navigate(View::Artist(aid, aname));
                return;
            }
        }

        if self.loading && self.tracks.is_empty() {
            ui.add_space(26.0);
            ui.vertical_centered(|ui| ui.spinner());
            return;
        }
        if self.tracks.is_empty() {
            ui.add_space(26.0);
            ui.vertical_centered(|ui| {
                let msg = if id.is_empty() {
                    "В твоей библиотеке нет треков этого релиза."
                } else {
                    "Spotify не отдаёт треки этого релиза из твоего региона. \
                     Включи VPN только для spotylite — и релиз откроется."
                };
                ui.label(RichText::new(msg).size(14.0).color(muted()));
            });
            return;
        }
        self.track_list(ui);
    }

    /// Страница настроек: какие разделы видны и где рисовать часы.
    /// Вкладка «Что нового»: короткая история изменений.
    fn new_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.label(RichText::new("Что нового").size(26.0).strong().color(txt()));
        ui.add_space(2.0);
        ui.label(
            RichText::new("Коротко о том, что появилось в последних версиях")
                .size(12.0)
                .color(muted()),
        );
        ui.add_space(14.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("whats_new")
            .show(ui, |ui| {
                for (ver, when, items) in CHANGELOG {
                    egui::Frame::NONE
                        .fill(card())
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width().min(760.0));
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(*ver)
                                        .size(14.0)
                                        .strong()
                                        .color(accent()),
                                );
                                ui.label(RichText::new(*when).size(11.5).color(muted()));
                            });
                            ui.add_space(7.0);
                            for it in *items {
                                ui.horizontal_top(|ui| {
                                    ui.label(
                                        RichText::new("•").size(13.0).color(accent()),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(*it).size(12.5).color(txt()),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.add_space(3.0);
                            }
                        });
                    ui.add_space(10.0);
                }
            });
    }

    /// Экран «Сейчас играет»: большая обложка, сведения о треке, управление и текст.
    /// Плавно раскручивает и останавливает винил, обновляет сглаженный спектр.
    fn tick_motion(&mut self, ctx: &egui::Context) {
        let dt = ctx.input(|i| i.stable_dt.min(0.1));
        // 33⅓ об/мин ≈ 3.49 рад/с, умноженные на скорость из настроек.
        // На паузе диск плавно замирает.
        let target = if self.playing {
            std::f32::consts::TAU * 0.5556 * self.settings.spin_speed.clamp(0.1, 4.0)
        } else {
            0.0
        };
        let k = 1.0 - (-dt / 0.45).exp();
        self.spin_speed += (target - self.spin_speed) * k;
        self.spin_angle =
            (self.spin_angle + self.spin_speed * dt) % std::f32::consts::TAU;

        // Полосы для «Волн»: быстрая атака и мягкий спад, чтобы столбики
        // не дёргались от кадрового шума БПФ.
        let live = self.playing && self.vis.live();
        let t = ctx.input(|i| i.time) as f32;
        for i in 0..visualizer::BANDS {
            let x = i as f32 / visualizer::BANDS as f32;
            let fallback = if self.playing {
                // Спектр ещё не поймали — мягкая «дышащая» волна.
                let w1 = (t * 2.6 + x * 9.0).sin().abs();
                let w2 = (t * 1.3 - x * 5.0).sin().abs();
                (0.16 + 0.36 * w1 * (0.45 + 0.55 * w2)) * (1.15 - x * 0.45)
            } else {
                // На паузе — тихое спокойное дыхание кольца.
                0.035 + 0.03 * (x * 7.0 + t * 0.9).sin().abs()
            };
            let target = if live {
                let lv = (self.vis.band(i) * 3.2).clamp(0.0, 1.0).powf(0.7);
                // Если захват отдаёт тишину — волна всё равно остаётся живой.
                lv.max(fallback * 0.8)
            } else {
                fallback
            };
            let v = &mut self.wave_vals[i];
            let kk = if target > *v {
                1.0 - (-dt / 0.045).exp()
            } else {
                1.0 - (-dt / 0.16).exp()
            };
            *v += (target - *v) * kk;
        }
        // Плавное проявление новой витрины после переключения «Винил · Постер · Волны».
        if self.stage_anim < 1.0 {
            self.stage_anim = (self.stage_anim + dt / 0.30).min(1.0);
            ctx.request_repaint();
        }
        if is_stage(&self.view) {
            ctx.request_repaint();
        }
    }

    /// Фон «витрины»: картинка (обложка трека, фото исполнителя или своё
    /// изображение) на весь экран, приглушённая тёмным градиентом, чтобы
    /// поверх неё читался любой текст. `dim` (0..=1) — сила затемнения:
    /// 0 отключает градиент полностью.
    fn hero_backdrop(
        &mut self,
        ui: &egui::Ui,
        cover: Option<&str>,
        strength: u8,
        dim: f32,
    ) {
        let dim = dim.clamp(0.0, 1.0);
        let rect = ui.max_rect().expand2(Vec2::new(24.0, 14.0));
        let tex = cover.and_then(|u| self.tex(u)).map(|t| t.id());
        let p = ui.painter().clone();
        p.rect_filled(rect, 0.0, Color32::from_rgb(0x0b, 0x0d, 0x10));
        if let Some(id) = tex {
            p.image(
                id,
                rect,
                uv_full(),
                Color32::from_rgba_unmultiplied(255, 255, 255, strength),
            );
        } else {
            // Пока обложки нет — мягкое зелёное свечение в центре.
            for (k, a) in [(0.95_f32, 10_u8), (0.70, 14), (0.45, 18)] {
                let r = Rect::from_center_size(
                    rect.center(),
                    Vec2::new(rect.width() * k, rect.height() * k),
                );
                p.rect_filled(
                    r,
                    CornerRadius::same(200),
                    accent_alpha(a),
                );
            }
        }
        // Сверху чуть затемняем, снизу — плотно (там панель управления).
        paint_vgrad(
            &p,
            rect,
            Color32::from_rgba_unmultiplied(8, 10, 13, (110.0 * dim) as u8),
            Color32::from_rgba_unmultiplied(8, 10, 13, (220.0 * dim) as u8),
        );
        // Слева темнее — там обычно текст.
        paint_hgrad(
            &p,
            rect,
            Color32::from_rgba_unmultiplied(8, 10, 13, (110.0 * dim) as u8),
            Color32::from_rgba_unmultiplied(8, 10, 13, (26.0 * dim) as u8),
        );
    }

    /// Переключатель экранов «витрины»: Винил · Постер · Волны.
    fn screen_tabs(&mut self, ui: &mut egui::Ui, active: View) {
        let clock_right = self.settings.clock
            && self.stage_clock_pos(&active) == StageClockPos::TopRight;
        let clock_w = 146.0 * self.settings.clock_scale.clamp(0.6, 1.8) + 8.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (label, v) in [
                ("Винил", View::NowPlaying),
                ("Постер", View::Poster),
                ("Волны", View::Waves),
            ] {
                let on = active == v;
                let col = if on {
                    on_accent()
                } else {
                    Color32::from_rgb(0xe4, 0xe9, 0xef)
                };
                let fill = if on {
                    accent()
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 22)
                };
                let b = egui::Button::new(
                    RichText::new(label).size(12.5).strong().color(col),
                )
                .fill(fill)
                .corner_radius(14)
                .min_size(Vec2::new(78.0, 28.0));
                if ui.add(b).clicked() && !on {
                    self.open_view(v);
                }
            }
            // На «Виниле» — переключатель режима с огромным диском.
            if active == View::NowPlaying {
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if clock_right {
                            // Справа сверху на «Виниле» живут часы — оставляем им место.
                            ui.add_space(clock_w);
                        }
                        let on = self.settings.vinyl_big;
                        let col = if on {
                            on_accent()
                        } else {
                            Color32::from_rgb(0xe4, 0xe9, 0xef)
                        };
                        let fill = if on {
                            accent()
                        } else {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 22)
                        };
                        let b = egui::Button::new(
                            RichText::new("Большой диск").size(12.5).strong().color(col),
                        )
                        .fill(fill)
                        .corner_radius(14)
                        .min_size(Vec2::new(118.0, 28.0));
                        if ui
                            .add(b)
                            .on_hover_text(
                                "Режим крупного винила: большой диск сбоку (сторона \
                                 выбирается в настройках), а рядом — управление и \
                                 текст трека с текстом песни под ним",
                            )
                            .clicked()
                        {
                            self.settings.vinyl_big = !on;
                            self.settings_dirty = Some(Instant::now());
                        }
                    },
                );
            }
        });
    }

    /// Где показывать часы на конкретной витрине.
    fn stage_clock_pos(&self, view: &View) -> StageClockPos {
        match view {
            View::NowPlaying => self.settings.clock_vinyl,
            View::Poster => self.settings.clock_poster,
            View::Waves => self.settings.clock_waves,
            _ => StageClockPos::TopRight,
        }
    }

    /// Часы поверх экрана-витрины в месте, выбранном для этой витрины.
    /// Рисуются на переднем слое, чтобы не зависеть от прокрутки содержимого.
    fn stage_clock(&self, ui: &egui::Ui, view: View) {
        if !self.settings.clock {
            return;
        }
        let pos = self.stage_clock_pos(&view);
        if !is_stage(&view) {
            return;
        }
        let area = ui.max_rect();
        let cs = self.settings.clock_scale.clamp(0.6, 1.8);
        let cw = 146.0 * cs;
        let ch = 42.0 * cs;
        let top_y = area.top() + 2.0;
        // Нижние углы на «Постере» и «Волнах» заняты управлением —
        // поднимаем часы над ним, чтобы не закрывать кнопки.
        let bottom_reserve = match (view, pos) {
            (View::Poster, StageClockPos::BottomLeft | StageClockPos::BottomRight) => {
                let pvc = self.settings.poster_controls_scale.clamp(0.5, 2.0);
                let ctrl_h = if self.settings.auto_hide_bar {
                    146.0 * pvc
                } else {
                    96.0 * pvc
                };
                if area.width() > 640.0 {
                    let cover_left = self.settings.poster_cover_side == DiscSide::Left;
                    let hits_ctrl = match pos {
                        StageClockPos::BottomLeft => !cover_left,
                        StageClockPos::BottomRight => cover_left,
                        _ => false,
                    };
                    if hits_ctrl { ctrl_h + 28.0 } else { 0.0 }
                } else {
                    ctrl_h + 28.0
                }
            }
            (View::Waves, StageClockPos::BottomRight) => {
                if area.width() >= 600.0 && area.height() >= 300.0 {
                    let vc = self.settings.waves_controls_scale.clamp(0.5, 2.0);
                    let extra = if self.settings.auto_hide_bar {
                        44.0 * vc
                    } else {
                        0.0
                    };
                    118.0 * vc + extra + 10.0
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        let bottom_y = area.bottom() - ch - 2.0 - bottom_reserve;
        let (x, y) = match pos {
            StageClockPos::TopRight => {
                // На узком окне вкладки витрин занимают всю верхнюю строку —
                // опускаем часы ниже, чтобы не перекрывать их.
                let crowded = area.width() < 700.0;
                (
                    area.right() - cw - 2.0,
                    if crowded { area.top() + 36.0 } else { top_y },
                )
            }
            StageClockPos::TopCenter => {
                // На узком окне вкладки витрин занимают центр — опускаем часы ниже.
                let crowded = area.width() < 760.0;
                (
                    area.center().x - cw * 0.5,
                    if crowded { area.top() + 36.0 } else { top_y },
                )
            }
            StageClockPos::BottomRight => (area.right() - cw - 2.0, bottom_y),
            StageClockPos::BottomLeft => (area.left() + 2.0, bottom_y),
        };
        let rect = Rect::from_min_size(egui::pos2(x, y), Vec2::new(cw, ch));
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("stage_clock"));
        let p = ui.ctx().layer_painter(layer);
        // Часы без подложки — только цифры и дата поверх фона витрины.
        let halign = match pos {
            StageClockPos::TopRight | StageClockPos::BottomRight => egui::Align::Max,
            StageClockPos::TopCenter => egui::Align::Center,
            StageClockPos::BottomLeft => egui::Align::Min,
        };
        let inner = rect.shrink2(Vec2::new(14.0 * cs, 3.0 * cs));
        paint_clock(&p, inner, halign, 19.0 * cs, 9.0 * cs, false, true);
    }

    /// Открыть исполнителя из имени под треком.
    fn artist_links(
        &mut self,
        ui: &mut egui::Ui,
        artists: &[(String, String)],
        size: f32,
        color: Color32,
    ) -> Option<(String, String)> {
        let mut click = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (ai, (aname, aid)) in artists.iter().enumerate() {
                if ai > 0 {
                    ui.label(RichText::new(",").size(size).color(STAGE_MUT));
                }
                let a = ui.add(
                    egui::Label::new(RichText::new(aname).size(size).color(color))
                        .sense(Sense::click()),
                );
                if a.on_hover_text("Открыть исполнителя")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    click = Some((aid.clone(), aname.clone()));
                }
            }
        });
        click
    }

    /// Строка «Альбом · …» — кликабельна, ведёт на релиз.
    fn album_link(&self, ui: &mut egui::Ui, t: &api::Track, size: f32, color: Color32) -> bool {
        if t.album.is_empty() {
            return false;
        }
        let a = ui.add(
            egui::Label::new(
                RichText::new(format!("Альбом · {}", t.album))
                    .size(size)
                    .color(color),
            )
            .sense(Sense::click()),
        );
        a.on_hover_text("Открыть релиз")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// Обрабатывает клик или протяжку по полосе перемотки.
    fn seek_from_pointer(&mut self, resp: &egui::Response, rect: Rect) {
        let dur = self.dur.max(1);
        if resp.is_pointer_button_down_on() {
            if let Some(p) = resp.interact_pointer_pos() {
                let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                self.seeking = true;
                self.pos = (f * dur as f32) as u32;
                self.pos_at = Instant::now();
            }
        }
        if resp.clicked() || resp.drag_stopped() {
            self.seeking = false;
            self.seek_until = Some(Instant::now() + Duration::from_secs(2));
            self.pos_at = Instant::now();
            let ms = self.pos;
            if let Some(d) = self.cmd_device() {
                self.ctrl(api::Req::Seek(d, ms));
                self.poll_soon();
            }
        }
    }

    /// Аккуратная полоса перемотки для «витрины»: тонкая линия, зелёная
    /// сыгранная часть, круглый бегунок и время по краям.
    fn hero_progress_scaled(&mut self, ui: &mut egui::Ui, k: f32) {
        let w = ui.available_width().clamp(160.0 * k, 760.0 * k);
        let h_line = 4.0 * k;
        let (rect, resp) = ui
            .allocate_exact_size(Vec2::new(w, 18.0 * k), Sense::click_and_drag());
        self.seek_from_pointer(&resp, rect);
        let dur = self.dur.max(1);
        let played = if self.seeking { self.pos } else { self.shown_pos() };
        let frac = (played as f32 / dur as f32).clamp(0.0, 1.0);
        let p = ui.painter();
        let line = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), h_line));
        let rad = (2.0 * k).max(1.0) as u8;
        p.rect_filled(
            line,
            CornerRadius::same(rad),
            Color32::from_rgba_unmultiplied(255, 255, 255, 46),
        );
        if frac > 0.0 {
            let fill_w = (line.width() * frac).max(4.0 * k);
            let fill = Rect::from_min_size(line.min, Vec2::new(fill_w, h_line));
            p.rect_filled(fill, CornerRadius::same(rad), accent());
        }
        let kx = line.left() + line.width() * frac;
        let kr = if resp.hovered() || self.seeking {
            6.5 * k
        } else {
            4.5 * k
        };
        p.circle_filled(egui::pos2(kx, rect.center().y), kr, STAGE_TXT);
        let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.add_space(2.0 * k);
        ui.allocate_ui_with_layout(
            Vec2::new(w, 16.0 * k),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(
                    RichText::new(fmt_time(played))
                        .size(11.5 * k)
                        .color(STAGE_MUT),
                );
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(fmt_time(dur))
                                .size(11.5 * k)
                                .color(STAGE_MUT),
                        );
                    },
                );
            },
        );
    }

    /// Рисует вращающийся винил и тонарм в квадрате `disc_rect`.
    fn paint_disc(
        &self,
        ui: &egui::Ui,
        disc_rect: Rect,
        tex: Option<egui::TextureId>,
        angle: f32,
        letter: &str,
        playing: bool,
    ) {
        let p = ui.painter();
        paint_vinyl(p, disc_rect, tex, angle, letter);
        let prog = if self.dur > 0 {
            (self.shown_pos() as f32 / self.dur as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        paint_tonearm(p, disc_rect, prog, playing);
    }

    /// Большой диск в режиме «Большой диск»: квадрат-подложка и сам винил.
    fn vinyl_big_disc(
        &self,
        ui: &mut egui::Ui,
        art_box: f32,
        disc_sz: f32,
        tex: Option<egui::TextureId>,
        angle: f32,
        letter: &str,
        playing: bool,
    ) {
        let (area, _) = ui.allocate_exact_size(Vec2::splat(art_box), Sense::hover());
        let disc_rect = Rect::from_center_size(area.center(), Vec2::splat(disc_sz));
        self.paint_disc(ui, disc_rect, tex, angle, letter, playing);
    }

    /// Текстовая часть «Винила»: статус, название, исполнители, альбом, мета.
    fn vinyl_text_info(
        &mut self,
        ui: &mut egui::Ui,
        t: &api::Track,
        artists: &[(String, String)],
        playing: bool,
        artist_click: &mut Option<(String, String)>,
        album_click: &mut bool,
        title_size: f32,
        k: f32,
    ) {
        let (status, status_col) = if playing {
            ("●  СЕЙЧАС ИГРАЕТ", accent())
        } else {
            ("❚❚  ПАУЗА", Color32::from_rgb(0xd4, 0xdb, 0xe3))
        };
        ui.label(
            RichText::new(status)
                .size(11.0 * k)
                .strong()
                .color(status_col),
        );
        ui.add_space(4.0 * k);
        ui.add(
            egui::Label::new(
                RichText::new(&t.name).size(title_size).strong().color(STAGE_TXT),
            )
            .wrap(),
        );
        ui.add_space(8.0 * k);
        let soft = Color32::from_rgb(0xd4, 0xdb, 0xe3);
        if artists.is_empty() {
            if !t.artists.is_empty() {
                ui.label(RichText::new(&t.artists).size(16.0 * k).color(soft));
            }
        } else if let Some(c) = self.artist_links(ui, artists, 16.0 * k, soft) {
            *artist_click = Some(c);
        }
        if !t.album.is_empty() {
            ui.add_space(6.0 * k);
            if self.album_link(ui, t, 13.5 * k, Color32::from_rgb(0xc2, 0xca, 0xd4)) {
                *album_click = true;
            }
        }
        let mut meta: Vec<String> = Vec::new();
        if let Some(y) = t.release_year {
            meta.push(y.to_string());
        }
        if t.duration_ms > 0 {
            meta.push(fmt_time(t.duration_ms));
        }
        if !meta.is_empty() {
            ui.add_space(3.0 * k);
            ui.label(
                RichText::new(meta.join("  ·  ")).size(12.5 * k).color(STAGE_MUT),
            );
        }
    }

    /// Ряд транспорта «Винила»: лайк, назад, play/pause, вперёд.
    fn vinyl_transport_row(
        &mut self,
        ui: &mut egui::Ui,
        t: &api::Track,
        liked: bool,
        k: f32,
    ) {
        ui.spacing_mut().item_spacing.x = 10.0 * k;
        let lb = glass_glyph_btn(ui, 40.0 * k, if liked { "♥" } else { "♡" }, liked);
        if lb
            .on_hover_text(if liked {
                "Убрать из любимых"
            } else {
                "Добавить в любимые треки"
            })
            .clicked()
        {
            self.req(api::Req::ToggleLike(t.uri.clone(), !liked));
        }
        let prev = glass_icon_btn(ui, 40.0 * k, Icon::Prev, false);
        if prev.on_hover_text("Предыдущий трек").clicked() {
            self.skip_track(false);
        }
        let play = glass_icon_btn(
            ui,
            56.0 * k,
            if self.playing { Icon::Pause } else { Icon::Play },
            true,
        );
        if play
            .on_hover_text(if self.playing { "Пауза" } else { "Играть" })
            .clicked()
        {
            self.media_toggle_play();
        }
        let next = glass_icon_btn(ui, 40.0 * k, Icon::Next, false);
        if next.on_hover_text("Следующий трек").clicked() {
            self.skip_track(true);
        }
    }

    fn vinyl_transport(
        &mut self,
        ui: &mut egui::Ui,
        t: &api::Track,
        liked: bool,
        centered: bool,
        k: f32,
    ) {
        if centered {
            // 40 + 10 + 40 + 10 + 56 + 10 + 40 = 206 px.
            ui.vertical_centered(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(206.0 * k, 56.0 * k),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| self.vinyl_transport_row(ui, t, liked, k),
                );
            });
        } else {
            ui.horizontal(|ui| self.vinyl_transport_row(ui, t, liked, k));
        }
    }

    /// Заголовок блока текста песни с кнопкой «Обновить».
    fn lyrics_header(&mut self, ui: &mut egui::Ui, k: f32) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("ТЕКСТ ПЕСНИ")
                    .size(11.0 * k)
                    .strong()
                    .color(STAGE_MUT),
            );
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let btn = egui::Button::new(
                        RichText::new("Обновить")
                            .size(11.0 * k)
                            .color(Color32::from_rgb(0xb9, 0xc4, 0xd2)),
                    )
                    .frame(false);
                    if ui
                        .add(btn)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Найти текст заново")
                        .clicked()
                    {
                        self.refresh_lyrics();
                    }
                },
            );
        });
    }

    /// Текст песни на «Виниле» — без рамки и карточки, единым блоком
    /// с остальным содержимым экрана.
    fn vinyl_lyrics_card(&mut self, ui: &mut egui::Ui, k: f32) {
        // Размер текста песни на «Виниле» регулируется отдельным ползунком.
        let z = k * self.settings.lyrics_scale.clamp(0.5, 2.5);
        self.lyrics_header(ui, z);
        ui.add_space(6.0 * z);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 196.0 * z),
            egui::Layout::top_down(egui::Align::Min),
            |ui| self.lyrics_body(ui, Color32::TRANSPARENT, "np_lyrics", z),
        );
    }

    /// Сведения о треке рядом с винилом: название, исполнители, альбом,
    /// перемотка и управление.
    fn vinyl_info(
        &mut self,
        ui: &mut egui::Ui,
        t: &api::Track,
        artists: &[(String, String)],
        liked: bool,
        playing: bool,
        artist_click: &mut Option<(String, String)>,
        album_click: &mut bool,
        title_size: f32,
    ) {
        self.vinyl_text_info(
            ui,
            t,
            artists,
            playing,
            artist_click,
            album_click,
            title_size,
            1.0,
        );
        let vc = self.settings.vinyl_controls_scale.clamp(0.5, 2.0);
        ui.add_space(14.0);
        self.hero_progress_scaled(ui, vc);
        ui.add_space(12.0);
        self.vinyl_transport(ui, t, liked, false, vc);
        if self.settings.auto_hide_bar {
            // Нижняя панель на витринах скрыта — её кнопки переехали сюда.
            ui.add_space(10.0);
            self.stage_extra_controls_scaled(ui, false, vc);
        }
    }

    fn now_playing_page(&mut self, ui: &mut egui::Ui) {
        self.tick_motion(ui.ctx());
        let Some(t) = self.now.clone() else {
            let pref = self.settings.backdrop_vinyl.clone();
            let dim = self.settings.backdrop_dim_vinyl.clamp(0.0, 1.0);
            self.stage_backdrop_opt(ui, None, &pref, 118, dim);
            self.screen_tabs(ui, View::NowPlaying);
            immersive_empty(
                ui,
                "Включи трек — и обложка превратится в крутящийся винил.",
            );
            self.stage_clock(ui, View::NowPlaying);
            return;
        };
        let cover_url = t.image_big.clone().or_else(|| t.image.clone());
        self.want_image(cover_url.clone());
        self.want_image(t.image.clone());
        let pref = self.settings.backdrop_vinyl.clone();
        let dim = self.settings.backdrop_dim_vinyl.clamp(0.0, 1.0);
        self.stage_backdrop(ui, &t, &pref, 118, dim);
        self.screen_tabs(ui, View::NowPlaying);

        let liked = self.liked.contains(&t.uri);
        let artists = t.artist_list();
        let mut artist_click: Option<(String, String)> = None;
        let mut album_click = false;
        let tex_id = cover_url
            .as_deref()
            .and_then(|u| self.tex(u))
            .map(|t| t.id());
        let angle = self.spin_angle;
        let playing = self.playing;
        let letter: String = t.name.chars().next().map(|c| c.to_string()).unwrap_or_default();
        let avail_w = ui.available_width();
        let avail_h = ui.available_height();
        let big = self.settings.vinyl_big;
        let wide = avail_w >= 640.0;
        let disc_left = self.settings.vinyl_disc_side == DiscSide::Left;
        let vc = self.settings.vinyl_controls_scale.clamp(0.5, 2.0);
        // В крупном режиме всё масштабируется вместе с окном: на большом
        // экране и диск, и кнопки, и текст растут пропорционально. Размер
        // элементов управления дополнительно регулируется в настройках.
        let k = if big {
            (avail_w / 1028.0).min(avail_h / 620.0).clamp(0.75, 1.7)
        } else {
            1.0
        };
        let kc = k * vc;
        let disc_sz = if big {
            // С одной стороны — диск, с другой — управление и текст
            // (колонка не уже ~430 px в масштабе элементов управления).
            let by_height = avail_h * 0.88;
            let by_width = avail_w * 0.62;
            let by_controls = avail_w - 430.0 * kc - 24.0 * k - 18.0 * k - 8.0;
            by_height.min(by_width).min(by_controls).max(200.0)
        } else if wide {
            (avail_w * 0.34).clamp(250.0, 330.0)
        } else {
            (avail_w * 0.62).clamp(190.0, 280.0)
        };
        let art_box = if big { disc_sz + 24.0 * k } else { disc_sz + 56.0 };
        let gap = 18.0 * k;
        // Ширина колонки управления и текста в режиме большого диска.
        let col_w = if big {
            (avail_w - art_box - gap).max(260.0)
        } else {
            (avail_w - 16.0).clamp(280.0, 560.0)
        };

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("now_vinyl")
            .show(ui, |ui| {
                if big {
                    ui.add_space(4.0 * k);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(gap, 0.0);
                        if disc_left {
                            self.vinyl_big_disc(
                                ui, art_box, disc_sz, tex_id, angle, &letter, playing,
                            );
                        }
                        // С другой стороны от диска: блоки управления,
                        // а под ними текст трека и текст песни.
                        ui.allocate_ui_with_layout(
                            Vec2::new(col_w, 8.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                self.hero_progress_scaled(ui, kc);
                                ui.add_space(10.0 * k);
                                self.vinyl_transport(ui, &t, liked, true, kc);
                                if self.settings.auto_hide_bar {
                                    ui.add_space(8.0 * k);
                                    self.stage_extra_controls_scaled(ui, true, kc);
                                }
                                ui.add_space(16.0 * k);
                                self.vinyl_text_info(
                                    ui,
                                    &t,
                                    &artists,
                                    playing,
                                    &mut artist_click,
                                    &mut album_click,
                                    30.0 * k,
                                    k,
                                );
                                ui.add_space(14.0 * k);
                                self.vinyl_lyrics_card(ui, k);
                            },
                        );
                        if !disc_left {
                            self.vinyl_big_disc(
                                ui, art_box, disc_sz, tex_id, angle, &letter, playing,
                            );
                        }
                    });
                    ui.add_space(10.0 * k);
                    return;
                }
                ui.add_space(8.0);
                if wide {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(14.0, 0.0);
                        let (area, _) =
                            ui.allocate_exact_size(Vec2::splat(art_box), Sense::hover());
                        let disc_rect = Rect::from_center_size(
                            area.center() + Vec2::new(-8.0, 6.0),
                            Vec2::splat(disc_sz),
                        );
                        self.paint_disc(
                            ui, disc_rect, tex_id, angle, &letter, playing,
                        );
                        ui.vertical(|ui| {
                            ui.add_space(6.0);
                            self.vinyl_info(
                                ui,
                                &t,
                                &artists,
                                liked,
                                playing,
                                &mut artist_click,
                                &mut album_click,
                                34.0,
                            );
                        });
                    });
                } else {
                    ui.vertical_centered(|ui| {
                        let (area, _) =
                            ui.allocate_exact_size(Vec2::splat(art_box), Sense::hover());
                        let disc_rect = Rect::from_center_size(
                            area.center() + Vec2::new(-8.0, 6.0),
                            Vec2::splat(disc_sz),
                        );
                        self.paint_disc(
                            ui, disc_rect, tex_id, angle, &letter, playing,
                        );
                    });
                    ui.add_space(8.0);
                    self.vinyl_info(
                        ui,
                        &t,
                        &artists,
                        liked,
                        playing,
                        &mut artist_click,
                        &mut album_click,
                        26.0,
                    );
                }
                ui.add_space(14.0);
                self.vinyl_lyrics_card(ui, 1.0);
                ui.add_space(10.0);
            });

        if let Some((id, name)) = artist_click {
            if !name.is_empty() {
                self.navigate(View::Artist(id, name));
            }
        } else if album_click {
            if let Some(aid) = t.album_id.clone() {
                self.navigate(View::Album(aid, t.album.clone()));
            }
        }
        self.stage_clock(ui, View::NowPlaying);
    }

    /// «Постер»: крупная типографика слева, наклонённая карточка обложки
    /// справа, на размытом фоне из той же обложки.
    fn poster_page(&mut self, ui: &mut egui::Ui) {
        self.tick_motion(ui.ctx());
        let Some(t) = self.now.clone() else {
            let pref = self.settings.backdrop_poster.clone();
            let dim = self.settings.backdrop_dim_poster.clamp(0.0, 1.0);
            self.stage_backdrop_opt(ui, None, &pref, 150, dim);
            self.screen_tabs(ui, View::Poster);
            immersive_empty(ui, "Включи трек — и здесь появится постер.");
            self.stage_clock(ui, View::Poster);
            return;
        };
        let cover_url = t.image_big.clone().or_else(|| t.image.clone());
        self.want_image(cover_url.clone());
        self.want_image(t.image.clone());
        let pref = self.settings.backdrop_poster.clone();
        let dim = self.settings.backdrop_dim_poster.clamp(0.0, 1.0);
        self.stage_backdrop(ui, &t, &pref, 150, dim);
        self.screen_tabs(ui, View::Poster);

        let tex_id = cover_url
            .as_deref()
            .and_then(|u| self.tex(u))
            .map(|t| t.id());
        let letter: String = t.name.chars().next().map(|c| c.to_string()).unwrap_or_default();
        let liked = self.liked.contains(&t.uri);
        let artists = t.artist_list();
        let mut artist_click: Option<(String, String)> = None;
        let mut album_click = false;

        let area = ui.available_rect_before_wrap();
        let w = area.width();
        let h = area.height();
        let p = ui.painter().clone();

        let show_cover = w > 640.0;
        // На широком окне рядом с обложкой появляется ещё и квадратная
        // фотография исполнителя в том же стиле и того же размера.
        let show_artist = show_cover && w >= 920.0;
        let artist_tex = if show_artist {
            if let Some(u) = self.artist_art_url(&t) {
                self.want_image(Some(u.clone()));
                self.tex(&u).map(|t| t.id())
            } else {
                self.want_artist_art(&t);
                None
            }
        } else {
            None
        };
        let cover_left = show_cover && self.settings.poster_cover_side == DiscSide::Left;
        let vc = self.settings.poster_controls_scale.clamp(0.5, 2.0);
        let text_w = if show_artist {
            w * 0.46
        } else if show_cover {
            w * 0.60
        } else {
            w - 10.0
        };
        let text_x = if cover_left { area.right() - text_w } else { area.left() };
        // Под текстом — мягкое затемнение, чтобы буквы не спорили с фоном.
        // Сила затемнения привязана к общему ползунку «Затемнение фона».
        let dark = Color32::from_rgba_unmultiplied(7, 9, 12, (150.0 * dim) as u8);
        let clear = Color32::from_rgba_unmultiplied(7, 9, 12, 0);
        paint_hgrad(
            &p,
            Rect::from_min_size(egui::pos2(text_x, area.top()), Vec2::new(text_w, h)),
            if cover_left { clear } else { dark },
            if cover_left { dark } else { clear },
        );

        let edge = 14.0;
        let gap = 16.0;
        // С фотографией исполнителя того же размера обе карточки должны
        // поместиться рядом с текстом, поэтому обложку дополнительно
        // ограничиваем шириной свободной части экрана.
        let cover_sz = if show_artist {
            let zone = w - text_w - edge * 2.0 - gap;
            (h * 0.50).min(zone / 2.4).clamp(110.0, 300.0)
        } else {
            (h * 0.50).min(w * 0.30).clamp(170.0, 300.0)
        };
        let artist_sz = if show_artist { cover_sz } else { 0.0 };
        if show_cover {
            let row_y = area.top() + h * 0.46;
            // «Полароид» с наклоном занимает примерно 0.6·size в каждую
            // сторону от центра, поэтому у края окна отступаем на столько.
            let artist_x = if cover_left {
                area.left() + edge + artist_sz * 0.60
            } else {
                area.right() - edge - artist_sz * 0.60
            };
            let artist_pos = if show_artist {
                Some(egui::pos2(artist_x, row_y))
            } else {
                None
            };
            let cover_x = if show_artist {
                if cover_left {
                    artist_x + artist_sz * 0.60 + gap + cover_sz * 0.60
                } else {
                    artist_x - artist_sz * 0.60 - gap - cover_sz * 0.60
                }
            } else if cover_left {
                area.left() + cover_sz * 0.60 + 10.0
            } else {
                area.right() - cover_sz * 0.60 - 10.0
            };
            let center = egui::pos2(cover_x, row_y);
            paint_tilted_cover(
                &p,
                center,
                cover_sz,
                if cover_left { 0.075 } else { -0.075 },
                tex_id,
                &letter,
            );
            if let Some(ac) = artist_pos {
                let a_letter: String = artists
                    .first()
                    .and_then(|(name, _)| name.chars().next())
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                // Фото исполнителя — такой же «полароид» и того же размера,
                // как обложка, только наклонено в другую сторону.
                paint_tilted_cover(
                    &p,
                    ac,
                    artist_sz,
                    if cover_left { -0.075 } else { 0.075 },
                    artist_tex,
                    &a_letter,
                );
                let label_y =
                    (ac.y + artist_sz * 0.5 + 24.0 + 15.0).min(area.bottom() - 21.0);
                p.text(
                    egui::pos2(ac.x, label_y),
                    Align2::CENTER_CENTER,
                    "ИСПОЛНИТЕЛЬ",
                    FontId::proportional(10.0),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 150),
                );
            }
            p.text(
                if cover_left {
                    egui::pos2(area.left() + 14.0, area.bottom() - 10.0)
                } else {
                    egui::pos2(area.right() - 14.0, area.bottom() - 10.0)
                },
                if cover_left {
                    Align2::LEFT_BOTTOM
                } else {
                    Align2::RIGHT_BOTTOM
                },
                "SPOTYLITE  ·  NOW PLAYING",
                FontId::proportional(10.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 110),
            );
        }

        let top = area.top() + (h * 0.055).clamp(4.0, 26.0);
        let bottom = area.bottom() - (h * 0.045).clamp(6.0, 20.0);
        let text_rect = if cover_left {
            Rect::from_min_max(
                egui::pos2(area.right() - text_w, top),
                egui::pos2(area.right() - 2.0, bottom),
            )
        } else {
            Rect::from_min_max(
                egui::pos2(area.left() + 2.0, top),
                egui::pos2(area.left() + text_w.min(w - 6.0), bottom),
            )
        };
        let big = (w * 0.058).clamp(34.0, 64.0);
        let nchars = t.name.chars().count();
        let title_sz = if nchars > 34 {
            big * 0.62
        } else if nchars > 22 {
            big * 0.82
        } else {
            big
        };

        // --- типографика ---
        let mut info_bottom = text_rect.top();
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (tag, _) =
                        ui.allocate_exact_size(Vec2::new(118.0, 22.0), Sense::hover());
                    ui.painter()
                        .rect_filled(tag, CornerRadius::same(11), accent());
                    ui.painter().text(
                        tag.center(),
                        Align2::CENTER_CENTER,
                        "СЕЙЧАС ИГРАЕТ",
                        FontId::proportional(10.5),
                        on_accent(),
                    );
                    ui.label(
                        RichText::new("SIDE A")
                            .size(11.0)
                            .strong()
                            .color(Color32::from_rgba_unmultiplied(255, 255, 255, 140)),
                    );
                });
                ui.add_space((h * 0.065).clamp(10.0, 34.0));
                ui.add(
                    egui::Label::new(
                        RichText::new(&t.name).size(title_sz).strong().color(STAGE_TXT),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);
                let (bar, _) =
                    ui.allocate_exact_size(Vec2::new(52.0, 4.0), Sense::hover());
                ui.painter()
                    .rect_filled(bar, CornerRadius::same(2), accent());
                ui.add_space(12.0);
                let soft = Color32::from_rgb(0xe6, 0xeb, 0xf1);
                if artists.is_empty() {
                    if !t.artists.is_empty() {
                        ui.label(RichText::new(&t.artists).size(21.0).color(soft));
                    }
                } else if let Some(c) = self.artist_links(ui, &artists, 21.0, soft) {
                    artist_click = Some(c);
                }
                if !t.album.is_empty() {
                    ui.add_space(6.0);
                    if self.album_link(
                        ui,
                        &t,
                        if show_cover { 13.5 } else { 12.5 },
                        Color32::from_rgb(0xc2, 0xca, 0xd4),
                    ) {
                        album_click = true;
                    }
                }
                let mut meta: Vec<String> = Vec::new();
                if let Some(y) = t.release_year {
                    meta.push(y.to_string());
                }
                if t.duration_ms > 0 {
                    meta.push(fmt_time(t.duration_ms));
                }
                if !meta.is_empty() {
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(meta.join("  ·  ")).size(12.5).color(STAGE_MUT),
                    );
                }
                info_bottom = ui.min_rect().bottom();
            },
        );

        // --- перемотка и управление внизу текстовой колонки ---
        let ctrl_h = if self.settings.auto_hide_bar {
            146.0 * vc
        } else {
            96.0 * vc
        };
        let ctrl_rect = Rect::from_min_max(
            egui::pos2(text_rect.left(), bottom - ctrl_h),
            egui::pos2(text_rect.right(), bottom),
        );
        // --- текст песни между шапкой и управлением ---
        let lyr_rect = Rect::from_min_max(
            egui::pos2(text_rect.left(), info_bottom + 10.0),
            egui::pos2(text_rect.right(), ctrl_rect.top() - 8.0),
        );
        let lz = self.settings.lyrics_scale_poster.clamp(0.5, 2.5);
        if lyr_rect.height() >= 54.0 * lz {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(lyr_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0 * lz;
                    self.lyrics_header(ui, lz);
                    let body_h = (ui.available_height() - 4.0 * lz).max(24.0 * lz);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.lyrics_body(ui, Color32::TRANSPARENT, "np_lyrics", lz),
                    );
                },
            );
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(ctrl_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.spacing_mut().item_spacing.y = 6.0 * vc;
                self.hero_progress_scaled(ui, vc);
                ui.horizontal(|ui| self.vinyl_transport_row(ui, &t, liked, vc));
                if self.settings.auto_hide_bar {
                    // Нижняя панель на витринах скрыта — её кнопки переехали сюда.
                    ui.add_space(8.0 * vc);
                    self.stage_extra_controls_scaled(ui, false, vc);
                }
            },
        );

        if let Some((id, name)) = artist_click {
            if !name.is_empty() {
                self.navigate(View::Artist(id, name));
            }
        } else if album_click {
            if let Some(aid) = t.album_id.clone() {
                self.navigate(View::Album(aid, t.album.clone()));
            }
        }
        self.stage_clock(ui, View::Poster);
    }

    /// Рисует круговой спектр вокруг винила: свечение, столбики и центр-винил.
    fn paint_waves_ring(
        &self,
        p: &egui::Painter,
        center: egui::Pos2,
        span: f32,
        r_cover: f32,
        ring: f32,
        bar_max: f32,
        tex_id: Option<egui::TextureId>,
        angle: f32,
        letter: &str,
    ) {
        // Мягкое радиальное зелёное свечение позади кольца.
        paint_radial_glow(
            p,
            center,
            span * 1.7 + 40.0,
            accent_alpha(54),
            accent_alpha(0),
        );
        // Круговой спектр: 96 столбиков, симметрично по обе стороны круга.
        let n = 96usize;
        let half = n / 2;
        let bands = self.wave_vals.len().max(2);
        let cool = Color32::from_rgb(0x5e, 0xd0, 0xff);
        for i in 0..n {
            let a = i as f32 / n as f32 * std::f32::consts::TAU
                - std::f32::consts::FRAC_PI_2;
            let bi = if i < half { i } else { n - 1 - i };
            let bf = bi as f32 / (half.max(2) - 1) as f32 * (bands - 1) as f32;
            let b0 = (bf.floor() as usize).min(bands - 1);
            let b1 = (b0 + 1).min(bands - 1);
            let bt = bf - b0 as f32;
            let v = (self.wave_vals[b0] * (1.0 - bt) + self.wave_vals[b1] * bt)
                .clamp(0.0, 1.0);
            let len = 3.0 + bar_max * v.powf(1.15);
            let dir = Vec2::new(a.cos(), a.sin());
            let p0 = egui::pos2(center.x + dir.x * ring, center.y + dir.y * ring);
            let p1 = egui::pos2(p0.x + dir.x * len, p0.y + dir.y * len);
            let col = mix_color(accent(), cool, v * 0.85).gamma_multiply(0.42 + 0.58 * v);
            p.line_segment([p0, p1], Stroke::new(3.2_f32, col));
        }
        p.circle_stroke(
            center,
            r_cover + 5.0,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
        );
        let disc_rect = Rect::from_center_size(center, Vec2::splat(r_cover * 2.0));
        paint_vinyl(p, disc_rect, tex_id, angle, letter);
    }

    /// «Волны»: большой круговой спектр звука вокруг вращающегося винила,
    /// а справа — текст песни, перемотка и управление.
    fn waves_page(&mut self, ui: &mut egui::Ui) {
        self.tick_motion(ui.ctx());
        let Some(t) = self.now.clone() else {
            let pref = self.settings.backdrop_waves.clone();
            let dim = self.settings.backdrop_dim_waves.clamp(0.0, 1.0);
            self.stage_backdrop_opt(ui, None, &pref, 88, dim);
            self.screen_tabs(ui, View::Waves);
            immersive_empty(ui, "Включи трек — спектр оживёт вокруг обложки.");
            self.stage_clock(ui, View::Waves);
            return;
        };
        let cover_url = t.image_big.clone().or_else(|| t.image.clone());
        self.want_image(cover_url.clone());
        self.want_image(t.image.clone());
        let pref = self.settings.backdrop_waves.clone();
        let dim = self.settings.backdrop_dim_waves.clamp(0.0, 1.0);
        self.stage_backdrop(ui, &t, &pref, 88, dim);
        self.screen_tabs(ui, View::Waves);

        let tex_id = cover_url
            .as_deref()
            .and_then(|u| self.tex(u))
            .map(|t| t.id());
        let angle = self.spin_angle;
        let letter: String = t.name.chars().next().map(|c| c.to_string()).unwrap_or_default();
        let liked = self.liked.contains(&t.uri);
        let artists = t.artist_list();
        let mut artist_click: Option<(String, String)> = None;
        let area = ui.available_rect_before_wrap();
        let w = area.width();
        let h = area.height();
        let vc = self.settings.waves_controls_scale.clamp(0.5, 2.0);
        let ls = self.settings.lyrics_scale_waves.clamp(0.5, 2.5);
        let lz = (vc * ls).clamp(0.5, 2.5);
        let extra = self.settings.auto_hide_bar;
        let soft = Color32::from_rgb(0xd0, 0xd8, 0xe1);

        if w >= 600.0 && h >= 300.0 {
            // Широкая раскладка: слева — почти во всю высоту большой круг,
            // справа — трек, текст песни и управление.
            let extra_h = if extra { 44.0 * vc } else { 0.0 };
            let body_bottom = area.bottom() - extra_h;
            let lyr_w = (w * 0.32).clamp(220.0, 360.0);
            let gap = 20.0;
            let left_w = (w - lyr_w - gap).max(200.0);
            let left_rect = Rect::from_min_max(
                area.min,
                egui::pos2(area.left() + left_w, body_bottom),
            );
            let right_rect = Rect::from_min_max(
                egui::pos2(area.right() - lyr_w, area.top()),
                egui::pos2(area.right(), body_bottom),
            );
            let span = ((left_rect.height() * 0.5 - 10.0).min(left_w * 0.5 - 8.0))
                .clamp(70.0, 340.0);
            let r_cover = (span * 0.38).clamp(48.0, 130.0);
            let ring = r_cover + 12.0;
            let bar_max = (span - ring).max(16.0);
            let center = left_rect.center();
            let p = ui.painter().clone();
            self.paint_waves_ring(
                &p, center, span, r_cover, ring, bar_max, tex_id, angle, &letter,
            );

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(right_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(&t.name).size(20.0).strong().color(STAGE_TXT),
                        )
                        .wrap(),
                    );
                    if artists.is_empty() {
                        if !t.artists.is_empty() {
                            ui.label(RichText::new(&t.artists).size(13.0).color(soft));
                        }
                    } else if let Some(c) =
                        self.artist_links(ui, &artists, 13.0, soft)
                    {
                        artist_click = Some(c);
                    }
                    ui.add_space(4.0);
                    self.lyrics_header(ui, lz);
                    ui.add_space(2.0);
                    let bottom_h = 118.0 * vc;
                    let lyr_h = (ui.available_height() - bottom_h - 8.0).max(48.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), lyr_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            self.lyrics_body(
                                ui,
                                Color32::TRANSPARENT,
                                "np_lyrics",
                                lz,
                            )
                        },
                    );
                    self.hero_progress_scaled(ui, vc);
                    ui.add_space(4.0);
                    self.vinyl_transport(ui, &t, liked, false, vc);
                },
            );
            if extra {
                let strip = Rect::from_min_max(
                    egui::pos2(area.left(), area.bottom() - 42.0 * vc),
                    egui::pos2(area.right(), area.bottom()),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(strip)
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                    |ui| self.stage_extra_controls_scaled(ui, true, vc),
                );
            }
        } else {
            // Узкое окно (в том числе с открытой правой панелью): кольцо
            // сверху, под ним управление, а текст песни — ниже в прокрутке.
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .id_salt("waves_narrow")
                .show(ui, |ui| {
                    let w = ui.available_width();
                    let span = (w * 0.40).clamp(78.0, 170.0);
                    let r_cover = (span * 0.38).clamp(40.0, 76.0);
                    let ring = r_cover + 10.0;
                    let bar_max = (span - ring).max(12.0);
                    let (ring_area, _) = ui.allocate_exact_size(
                        Vec2::new(w, span * 2.0 + 10.0),
                        Sense::hover(),
                    );
                    let p = ui.painter().clone();
                    self.paint_waves_ring(
                        &p,
                        ring_area.center(),
                        span,
                        r_cover,
                        ring,
                        bar_max,
                        tex_id,
                        angle,
                        &letter,
                    );
                    ui.add_space(4.0);
                    ui.vertical_centered(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&t.name).size(18.0).strong().color(STAGE_TXT),
                            )
                            .wrap(),
                        );
                        if artists.is_empty() {
                            if !t.artists.is_empty() {
                                ui.label(RichText::new(&t.artists).size(12.5).color(soft));
                            }
                        } else if let Some(c) =
                            self.artist_links(ui, &artists, 12.5, soft)
                        {
                            artist_click = Some(c);
                        }
                    });
                    ui.add_space(6.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    self.hero_progress_scaled(ui, vc);
                    ui.add_space(4.0);
                    self.vinyl_transport(ui, &t, liked, true, vc);
                    if extra {
                        ui.add_space(4.0);
                        self.stage_extra_controls_scaled(ui, true, vc);
                    }
                    ui.add_space(10.0);
                    self.lyrics_header(ui, lz);
                    ui.add_space(4.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 230.0 * lz),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            self.lyrics_body(
                                ui,
                                Color32::TRANSPARENT,
                                "np_lyrics",
                                lz,
                            )
                        },
                    );
                    ui.add_space(12.0);
                });
        }

        if let Some((id, name)) = artist_click {
            if !name.is_empty() {
                self.navigate(View::Artist(id, name));
            }
        }
        self.stage_clock(ui, View::Waves);
    }

    /// Окно создания плейлиста.
    fn playlist_dialog(&mut self, ctx: &egui::Context) {
        if !self.pl_dialog {
            return;
        }
        let mut open = true;
        let mut create = false;
        let mut cancel = false;
        // Затемняем фон и перехватываем клики, чтобы окно ощущалось модальным.
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("pl_dialog_dim"))
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(110));
                let _ = resp;
            });
        let editing = self.pl_edit_id.is_some();
        egui::Window::new(
            RichText::new(if editing {
                "Изменить сведения"
            } else {
                "Новый плейлист"
            })
            .size(16.0)
            .strong()
            .color(txt()),
        )
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.add_space(2.0);
                ui.label(RichText::new("Название").size(11.0).strong().color(muted()));
                ui.add_space(3.0);
                let name = ui.add_sized(
                    [ui.available_width(), 30.0],
                    egui::TextEdit::singleline(&mut self.pl_name)
                        .hint_text("Например, «В дорогу»")
                        .margin(Vec2::new(10.0, 6.0)),
                );
                if name.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    create = true;
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Описание (необязательно)")
                        .size(11.0)
                        .strong()
                        .color(muted()),
                );
                ui.add_space(3.0);
                ui.add_sized(
                    [ui.available_width(), 64.0],
                    egui::TextEdit::multiline(&mut self.pl_desc)
                        .hint_text("Пара слов о подборке")
                        .margin(Vec2::new(10.0, 6.0)),
                );
                if !editing {
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.pl_private, "Приватный — виден только мне");
                }
                if let Some(e) = &self.pl_err {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(e)
                            .size(11.5)
                            .color(danger_col()),
                    );
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let ready = !self.pl_name.trim().is_empty() && !self.pl_creating;
                    let btn = egui::Button::new(
                        RichText::new(if self.pl_creating {
                            if editing {
                                "Сохраняю…"
                            } else {
                                "Создаю…"
                            }
                        } else if editing {
                            "Сохранить"
                        } else {
                            "Создать плейлист"
                        })
                        .size(13.0)
                        .strong()
                        .color(if ready { on_accent() } else { muted() }),
                    )
                    .fill(if ready { accent() } else { card() })
                    .corner_radius(8)
                    .min_size(Vec2::new(170.0, 32.0));
                    if ui.add_enabled(ready, btn).clicked() {
                        create = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Отмена").size(12.5).color(txt()))
                                .fill(card())
                                .corner_radius(8)
                                .min_size(Vec2::new(84.0, 32.0)),
                        )
                        .clicked()
                    {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
            });
        if !open || cancel {
            self.pl_dialog = false;
            self.pl_creating = false;
            self.pl_edit_id = None;
            return;
        }
        if create && !self.pl_creating {
            if self.pl_name.trim().is_empty() {
                self.pl_err = Some("Впиши название плейлиста.".into());
            } else if let Some(id) = self.pl_edit_id.clone() {
                self.pl_creating = true;
                self.pl_err = None;
                self.req(api::Req::EditPlaylist {
                    id,
                    name: self.pl_name.trim().to_string(),
                    desc: self.pl_desc.trim().to_string(),
                });
            } else {
                let user = self.profile.id.clone();
                if user.is_empty() {
                    self.pl_err = Some(
                        "Профиль ещё загружается — попробуй через секунду.".into(),
                    );
                } else {
                    self.pl_creating = true;
                    self.pl_err = None;
                    self.req(api::Req::CreatePlaylist {
                        user,
                        name: self.pl_name.trim().to_string(),
                        desc: self.pl_desc.trim().to_string(),
                        public: !self.pl_private,
                    });
                }
            }
        }
    }

    /// Подтверждение удаления плейлиста.
    fn pl_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(pl) = self.pl_delete.clone() else {
            return;
        };
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("pl_delete_dim"))
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(110));
                let _ = resp;
            });
        egui::Window::new(RichText::new("Удалить плейлист?").size(16.0).strong().color(txt()))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Удалить «{}» из библиотеки Spotify?",
                        pl.name
                    ))
                    .size(13.0)
                    .color(txt()),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Плейлист исчезнет из списка слева. Это действие нельзя отменить.")
                        .size(11.5)
                        .color(muted()),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let ready = !self.pl_deleting;
                    let btn = egui::Button::new(
                        RichText::new(if self.pl_deleting {
                            "Удаляю…"
                        } else {
                            "Удалить"
                        })
                        .size(13.0)
                        .strong()
                        .color(if ready { on_accent() } else { muted() }),
                    )
                    .fill(if ready {
                        Color32::from_rgb(0xd9, 0x3a, 0x3a)
                    } else {
                        card()
                    })
                    .corner_radius(8)
                    .min_size(Vec2::new(120.0, 32.0));
                    if ui.add_enabled(ready, btn).clicked() {
                        confirm = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Отмена").size(12.5).color(txt()))
                                .fill(card())
                                .corner_radius(8)
                                .min_size(Vec2::new(84.0, 32.0)),
                        )
                        .clicked()
                    {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
            });
        if !open || cancel {
            self.pl_delete = None;
            self.pl_deleting = false;
            return;
        }
        if confirm && !self.pl_deleting {
            self.pl_deleting = true;
            self.err = None;
            self.req(api::Req::DeletePlaylist { id: pl.id.clone() });
        }
    }

    /// Раздел «Обновление» в настройках: версия, проверка, загрузка и установка.
    fn update_section(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("ОБНОВЛЕНИЕ").size(11.0).strong().color(muted()));
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Установлена версия v{}",
                update::CURRENT_VERSION
            ))
            .size(12.5)
            .color(txt()),
        );
        ui.add_space(4.0);
        match self.upd_state.clone() {
            UpdState::Idle => {
                if upd_button(ui, "Проверить обновления", false).clicked() {
                    self.start_update_check(true);
                }
            }
            UpdState::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Проверяю GitHub…").size(12.0).color(muted()));
                });
            }
            UpdState::UpToDate => {
                ui.label(
                    RichText::new("У вас последняя версия.")
                        .size(12.0)
                        .color(accent()),
                );
                ui.add_space(4.0);
                if upd_button(ui, "Проверить снова", false).clicked() {
                    self.start_update_check(true);
                }
            }
            UpdState::Available(rel) => {
                ui.label(
                    RichText::new(format!("Доступна версия v{}", rel.version))
                        .size(12.5)
                        .strong()
                        .color(txt()),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if rel.asset_url.is_some() {
                        if upd_button(ui, "Скачать обновление", true).clicked() {
                            self.start_update_download(rel.clone());
                        }
                    } else {
                        ui.label(
                            RichText::new(
                                "В релизе нет готового spotylite.exe — скачайте вручную.",
                            )
                            .size(12.0)
                            .color(muted()),
                        );
                    }
                    if !rel.html_url.is_empty()
                        && upd_button(ui, "Открыть релиз", false).clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl {
                            url: rel.html_url.clone(),
                            new_tab: true,
                        });
                    }
                });
                ui.label(
                    RichText::new(
                        "Новая версия скачается в фоне и установится при перезапуске.",
                    )
                    .size(11.5)
                    .color(muted()),
                );
            }
            UpdState::Downloading(_rel) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Скачиваю обновление с GitHub…")
                            .size(12.0)
                            .color(muted()),
                    );
                });
            }
            UpdState::Ready(rel, path) => {
                ui.label(
                    RichText::new(format!(
                        "Версия v{} скачана и готова к установке.",
                        rel.version
                    ))
                    .size(12.5)
                    .strong()
                    .color(accent()),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if upd_button(ui, "Обновить и перезапустить", true).clicked() {
                        self.install_update(&path);
                    }
                    if !rel.html_url.is_empty()
                        && upd_button(ui, "Открыть релиз", false).clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl {
                            url: rel.html_url.clone(),
                            new_tab: true,
                        });
                    }
                });
                ui.label(
                    RichText::new(
                        "Плеер и Soloist закроются, файл заменится и spotylite откроется заново.",
                    )
                    .size(11.5)
                    .color(muted()),
                );
            }
            UpdState::Failed(e) => {
                ui.label(
                    RichText::new(format!("Не удалось проверить обновления: {e}"))
                        .size(12.0)
                        .color(danger_col()),
                );
                ui.add_space(4.0);
                if upd_button(ui, "Проверить снова", false).clicked() {
                    self.start_update_check(true);
                }
            }
        }
        ui.add_space(2.0);
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.label(RichText::new("Настройки").size(26.0).strong().color(txt()));
        ui.add_space(2.0);
        ui.label(
            RichText::new("Изменения сохраняются сразу")
                .size(12.0)
                .color(muted()),
        );
        ui.add_space(12.0);

        let mut s = self.settings.clone();
        let mut changed = false;
        let mut restart = false;
        let mut cat = self.settings_cat;

        ui.horizontal_top(|ui| {
            // Слева — список категорий, справа — содержимое выбранной.
            ui.allocate_ui_with_layout(
                Vec2::new(190.0, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .id_salt("settings_cats")
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for c in SettingsCat::all() {
                                let on = c == cat;
                                let (rect, resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 28.0),
                                    Sense::click(),
                                );
                                let p = ui.painter();
                                if on {
                                    p.rect_filled(rect, CornerRadius::same(8), accent());
                                } else if resp.hovered() {
                                    p.rect_filled(
                                        rect,
                                        CornerRadius::same(8),
                                        card(),
                                    );
                                }
                                p.text(
                                    egui::pos2(rect.left() + 12.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    c.label(),
                                    FontId::proportional(13.0),
                                    if on {
                                        on_accent()
                                    } else {
                                        txt()
                                    },
                                );
                                if resp.clicked() {
                                    cat = c;
                                }
                            }
                        });
                },
            );
            ui.add_space(14.0);
            // Тонкая вертикальная черта между колонками.
            let (sep_rect, _) =
                ui.allocate_exact_size(Vec2::new(1.0, ui.available_height()), Sense::hover());
            ui.painter().rect_filled(
                sep_rect,
                0,
                overlay_alpha(18),
            );
            ui.add_space(14.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.label(
                        RichText::new(cat.label())
                            .size(17.0)
                            .strong()
                            .color(txt()),
                    );
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .id_salt("settings")
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            match cat {
                                SettingsCat::Update => {
                                    self.update_section(ui);
                                }
                                SettingsCat::Playback => {
                                    changed |= ui
                                        .checkbox(
                                            &mut s.explicit,
                                            "Показывать треки с пометкой 18+",
                                        )
                                        .changed();
                                }
                                SettingsCat::Stages => {
                                    changed |= ui
                                        .checkbox(
                                            &mut s.auto_hide_bar,
                                            "Скрывать панель на «Виниле», «Постере» и «Волнах»",
                                        )
                                        .on_hover_text(
                                            "На экранах «Винил», «Постер» и «Волны» нижняя панель убирается, \
                                             а все её кнопки переезжают на сам экран.",
                                        )
                                        .changed();
                                    ui.label(
                                        RichText::new(
                                            "Когда панель скрыта, на витринах остаются шафл, DJ, очередь, текст, \
                                             мини-плеер, устройство и громкость.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(4.0);
                                    changed |= ui
                                        .checkbox(
                                            &mut s.auto_hide_pages,
                                            "Автоскрытие нижней панели в остальных разделах",
                                        )
                                        .on_hover_text(
                                            "В главной, поиске, плейлистах и настройках панель плавно уезжает вниз \
                                             после пары секунд без движения мыши и возвращается, когда курсор идёт \
                                             к нижнему краю окна. Если выключить — панель остаётся на месте.",
                                        )
                                        .changed();
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new("Панели на витринах")
                                            .size(12.5)
                                            .strong()
                                            .color(txt()),
                                    );
                                    changed |= ui
                                        .checkbox(
                                            &mut s.hide_left_stage,
                                            "Скрывать левую панель на витринах",
                                        )
                                        .on_hover_text(
                                            "На «Виниле», «Постере» и «Волнах» левая панель прячется \
                                             за левый край окна и плавно выезжает, когда курсор \
                                             подходит к левому краю.",
                                        )
                                        .changed();
                                    changed |= ui
                                        .checkbox(
                                            &mut s.hide_top_stage,
                                            "Скрывать верхнюю панель на витринах",
                                        )
                                        .on_hover_text(
                                            "На «Виниле», «Постере» и «Волнах» верхняя панель с поиском \
                                             прячется за верхний край и плавно выезжает вместе с тремя \
                                             кружками окна, когда курсор подходит к верхнему краю.",
                                        )
                                        .changed();
                                    changed |= ui
                                        .checkbox(
                                            &mut s.hide_right_stage,
                                            "Скрывать правую панель на витринах",
                                        )
                                        .on_hover_text(
                                            "На витринах правая панель «Очередь / Недавно / Текст» убирается, \
                                             а её вкладки открываются заново в обычных разделах.",
                                        )
                                        .changed();
                                }
                                SettingsCat::Vinyl => {
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.spin_speed,
                                        "Скорость вращения винила",
                                        "1× — как пластинка на 33⅓ об/мин. На паузе диск плавно останавливается.",
                                        0.25,
                                        3.0,
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "Сейчас: {:.2}× — примерно {:.0} об/мин",
                                            s.spin_speed,
                                            33.333 * s.spin_speed
                                        ))
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(6.0);
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.vinyl_controls_scale,
                                        "Размер элементов управления в «Виниле»",
                                        "Масштабирует перемотку, кнопки транспорта, ряд кнопок \
                                         нижней панели и громкость на экране «Винил». В режиме \
                                         «Большой диск» размер ещё и подстраивается под окно.",
                                        0.6,
                                        1.8,
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new("Диск в режиме «Большой диск»:")
                                                .size(12.5)
                                                .color(txt()),
                                        );
                                        ui.add_space(2.0);
                                        for side in DiscSide::all() {
                                            changed |= ui
                                                .radio_value(&mut s.vinyl_disc_side, side, side.label())
                                                .on_hover_text(
                                                    "С какой стороны показывать большой диск: управление \
                                                     и текст всегда остаются в соседней колонке.",
                                                )
                                                .changed();
                                        }
                                    });
                                }
                                SettingsCat::Poster => {
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.poster_controls_scale,
                                        "Размер элементов управления на «Постере»",
                                        "Масштабирует перемотку, кнопки транспорта и ряд кнопок \
                                         нижней панели на экране «Постер».",
                                        0.6,
                                        1.8,
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new("Обложка на «Постере»:")
                                                .size(12.5)
                                                .color(txt()),
                                        );
                                        ui.add_space(2.0);
                                        for side in DiscSide::all() {
                                            changed |= ui
                                                .radio_value(&mut s.poster_cover_side, side, side.label())
                                                .on_hover_text(
                                                    "С какой стороны показывать наклонённую обложку: \
                                                     текст и управление переезжают на другую сторону.",
                                                )
                                                .changed();
                                        }
                                    });
                                    ui.label(
                                        RichText::new(
                                            "На широком окне справа от обложки появляется круглая \
                                             фотография исполнителя.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                }
                                SettingsCat::Waves => {
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.waves_controls_scale,
                                        "Размер элементов управления на «Волнах»",
                                        "Масштабирует перемотку, кнопки транспорта и ряд кнопок \
                                         нижней панели на экране «Волны».",
                                        0.6,
                                        1.8,
                                    );
                                }
                                SettingsCat::Backdrops => {
                                    ui.label(
                                        RichText::new(
                                            "«Альбом» — обложка текущего трека, «Исполнитель» — фото артиста \
                                             из Spotify, «Своё изображение» — файл PNG или JPEG с компьютера. \
                                             Пока фото или файл не загрузились, показывается обложка. \
                                             У каждой витрины есть по два тематических фона: у «Винила» — \
                                             светлое и тёмное дерево проигрывателя, у «Постера» — пробковая \
                                             и тёмная доска с кнопками, у «Волн» — ночное море и море на \
                                             закате. Ползунок «Затемнение фона» регулирует затемнение под \
                                             текстом вплоть до полного отключения (0%).",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(4.0);
                                    changed |= backdrop_setting_ui(
                                        ui,
                                        "«Винил»:",
                                        &mut s.backdrop_vinyl,
                                        &[BackdropKind::Wood, BackdropKind::WoodDark],
                                        &mut s.backdrop_dim_vinyl,
                                    );
                                    ui.add_space(4.0);
                                    changed |= backdrop_setting_ui(
                                        ui,
                                        "«Постер»:",
                                        &mut s.backdrop_poster,
                                        &[BackdropKind::Board, BackdropKind::BoardDark],
                                        &mut s.backdrop_dim_poster,
                                    );
                                    ui.add_space(4.0);
                                    changed |= backdrop_setting_ui(
                                        ui,
                                        "«Волны»:",
                                        &mut s.backdrop_waves,
                                        &[BackdropKind::Sea, BackdropKind::SeaSunset],
                                        &mut s.backdrop_dim_waves,
                                    );
                                }
                                SettingsCat::Lyrics => {
                                    ui.label(
                                        RichText::new(
                                            "Размер текста песен на каждой витрине. В правой панели \
                                             «Текст» используется размер с «Винила».",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.lyrics_scale,
                                        "Текст песни на «Виниле»",
                                        "Размер строк текста песни на экране «Винил» и в правой панели «Текст».",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.lyrics_scale_poster,
                                        "Текст песни на «Постере»",
                                        "Размер строк текста песни на экране «Постер».",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.lyrics_scale_waves,
                                        "Текст песни на «Волнах»",
                                        "Размер строк текста песни на экране «Волны».",
                                        0.6,
                                        1.8,
                                    );
                                }
                                SettingsCat::Buttons => {
                                    ui.label(
                                        RichText::new(
                                            "Размеры кнопок и строки поиска в верхней панели и левой колонке.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.bell_scale,
                                        "Колокольчик",
                                        "Размер кнопки уведомлений в верхней панели.",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.clock_scale,
                                        "Часы",
                                        "Размер часов в верхней панели и на витринах.",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.search_scale,
                                        "Поисковая строка",
                                        "Размер строки поиска в верхней панели.",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.back_scale,
                                        "Кнопка «Назад»",
                                        "Размер кнопки возврата в верхней панели.",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.logo_scale,
                                        "Логотип",
                                        "Размер логотипа spotylite в левой панели.",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.nav_liked_scale,
                                        "Кнопка «Любимые треки»",
                                        "Размер пункта «Любимые треки» в левой панели.",
                                        0.6,
                                        1.8,
                                    );
                                    changed |= settings_scale_slider(
                                        ui,
                                        &mut s.nav_settings_scale,
                                        "Кнопка «Настройки»",
                                        "Размер пункта «Настройки» в левой панели.",
                                        0.6,
                                        1.8,
                                    );
                                }
                                SettingsCat::Clock => {
                                    changed |= ui.checkbox(&mut s.clock, "Показывать часы").changed();
                                    ui.label(
                                        RichText::new(
                                            "В обычных разделах часы показываются в верхней панели или \
                                             в нижней панели плеера — место выбирается ниже.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_enabled_ui(s.clock, |ui| {
                                        ui.label(
                                            RichText::new("Обычные разделы:")
                                                .size(12.5)
                                                .strong()
                                                .color(txt()),
                                        );
                                        for p in ClockPos::all() {
                                            changed |= ui
                                                .radio_value(&mut s.clock_pos, p, p.label())
                                                .changed();
                                        }
                                        ui.add_space(8.0);
                                        ui.label(
                                            RichText::new("Витрины:")
                                                .size(12.5)
                                                .strong()
                                                .color(txt()),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "На «Виниле», «Постере» и «Волнах» часы рисуются поверх \
                                                 самого экрана — для каждой витрины место своё.",
                                            )
                                            .size(11.5)
                                            .color(muted()),
                                        );
                                        changed |= stage_clock_setting_ui(
                                            ui,
                                            "«Винил»",
                                            &mut s.clock_vinyl,
                                        );
                                        changed |= stage_clock_setting_ui(
                                            ui,
                                            "«Постер»",
                                            &mut s.clock_poster,
                                        );
                                        changed |= stage_clock_setting_ui(
                                            ui,
                                            "«Волны»",
                                            &mut s.clock_waves,
                                        );
                                    });
                                }
                                SettingsCat::Sidebar => {
                                    changed |= ui
                                        .checkbox(
                                            &mut s.hide_side_panels,
                                            "Скрывать левую и верхнюю панели",
                                        )
                                        .on_hover_text(
                                            "Левая панель прячется за левый край окна, верхняя — за верхний. \
                                             Наведите курсор на левый край — выедет левая панель, на верхний — \
                                             верхняя. Работает во всех разделах.",
                                        )
                                        .changed();
                                    ui.label(
                                        RichText::new(
                                            "При включённом скрытии панели плавно выезжают, когда курсор \
                                             подходит к левому или верхнему краю окна.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(6.0);
                                    changed |= ui
                                        .checkbox(&mut s.show_favorites, "Избранные плейлисты")
                                        .changed();
                                    changed |= ui
                                        .checkbox(&mut s.compact_side, "Только крупные обложки")
                                        .changed();
                                    changed |= ui
                                        .add(
                                            egui::Slider::new(&mut s.cover_sz, 10.0..=220.0)
                                                .text("Размер обложек")
                                                .suffix(" px"),
                                        )
                                        .changed();
                                    ui.label(
                                        RichText::new(
                                            "Панель можно тянуть за правый край: в узком виде остаются только обложки.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                }
                                SettingsCat::Home => {
                                    changed |= ui
                                        .checkbox(&mut s.show_daily, "Плейлисты дня")
                                        .changed();
                                    changed |= ui
                                        .checkbox(&mut s.show_years, "Плейлисты года")
                                        .changed();
                                    changed |= ui
                                        .checkbox(&mut s.show_mine, "Твои плейлисты")
                                        .changed();
                                }
                                SettingsCat::YearLists => {
                                    ui.label(
                                        RichText::new(
                                            "Ссылки на «Твой топ» из Spotify — по одной на строку. \
                                             Название и обложку подтяну сам, треки — при открытии. \
                                             Ссылку берём в Spotify: плейлист → «...» → Поделиться.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    changed |= ui
                                        .add(
                                            egui::TextEdit::multiline(&mut s.year_links)
                                                .desired_rows(4)
                                                .desired_width(f32::INFINITY)
                                                .hint_text("https://open.spotify.com/playlist/…"),
                                        )
                                        .changed();
                                    if s.year_links.trim().is_empty() {
                                        ui.label(
                                            RichText::new(
                                                "Пока пусто — соберу подборку из любимых.",
                                            )
                                            .size(11.0)
                                            .color(muted()),
                                        );
                                    }
                                }
                                SettingsCat::Output => {
                                    if self.devices.is_empty() {
                                        ui.label(
                                            RichText::new(
                                                "Список пуст: звук ещё не подключён. Запусти воспроизведение \
                                                 в Spotify — устройство «Spotylite» появится здесь.",
                                            )
                                            .size(11.5)
                                            .color(muted()),
                                        );
                                    } else {
                                        let mut pick: Option<String> = None;
                                        for d in &self.devices {
                                            let on =
                                                self.device_id.as_deref() == Some(d.id.as_str());
                                            let label = if d.is_active {
                                                format!("{}  ·  активное", d.name)
                                            } else {
                                                d.name.clone()
                                            };
                                            if ui.radio(on, label).clicked() && !on {
                                                pick = Some(d.id.clone());
                                            }
                                        }
                                        if let Some(id) = pick {
                                            self.device_id = Some(id.clone());
                                            self.ctrl(api::Req::Transfer(id));
                                            self.toast("Устройство вывода переключено");
                                        }
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Обновить список")
                                                    .size(12.0)
                                                    .color(txt()),
                                            )
                                            .fill(card())
                                            .corner_radius(6),
                                        )
                                        .clicked()
                                    {
                                        self.ctrl(api::Req::Devices);
                                    }
                                }
                                SettingsCat::Account => {
                                    if !self.profile.name.is_empty() {
                                        ui.label(
                                            RichText::new(format!(
                                                "Подключён: {}",
                                                self.profile.name
                                            ))
                                            .size(12.0)
                                            .color(txt()),
                                        );
                                        ui.add_space(4.0);
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Переподключить Spotify")
                                                    .size(12.5)
                                                    .color(txt()),
                                            )
                                            .fill(card())
                                            .corner_radius(6),
                                        )
                                        .on_hover_text(
                                            "Выйти и войти заново. Нужно один раз после обновления, \
                                             чтобы Spotify разрешил создавать плейлисты.",
                                        )
                                        .clicked()
                                    {
                                        restart = true;
                                    }
                                }
                                SettingsCat::Appearance => {
                                    ui.label(
                                        RichText::new("Основной цвет")
                                            .size(13.5)
                                            .strong()
                                            .color(txt()),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "Фон окна, панелей, карточек и полей. Остальные \
                                             поверхности и текст подстраиваются под него.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(4.0);
                                    const MAIN_PRESETS: [(&str, &str); 8] = [
                                        ("Ночной", "#101216"),
                                        ("Чёрный", "#060709"),
                                        ("Графит", "#191b1f"),
                                        ("Тёмно-синий", "#0b1424"),
                                        ("Тёмно-фиолетовый", "#151026"),
                                        ("Хвойный", "#0a1712"),
                                        ("Бордовый", "#1d0f15"),
                                        ("Тёплый", "#1b1610"),
                                    ];
                                    changed |= color_picker(
                                        ui,
                                        &mut s.main_color,
                                        &MAIN_PRESETS,
                                        [0x10, 0x12, 0x16],
                                        "#101216",
                                    );
                                    ui.label(
                                        RichText::new(
                                            "Можно выбрать готовый оттенок, открыть палитру \
                                             или вписать HEX-код. Цвет применяется сразу.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    if parse_hex_color(&s.main_color).is_none() {
                                        ui.label(
                                            RichText::new(
                                                "HEX-код не распознан — останется прежний цвет.",
                                            )
                                            .size(11.5)
                                            .color(warn_col()),
                                        );
                                    }
                                    ui.add_space(16.0);
                                    ui.label(
                                        RichText::new("Цвет акцента")
                                            .size(13.5)
                                            .strong()
                                            .color(txt()),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "Кнопки, полосы перемотки, активные вкладки, \
                                             переключатели и подсветка.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(4.0);
                                    const ACCENT_PRESETS: [(&str, &str); 8] = [
                                        ("Зелёный", "#1db954"),
                                        ("Изумруд", "#10b981"),
                                        ("Голубой", "#38bdf8"),
                                        ("Синий", "#4f7cff"),
                                        ("Фиолетовый", "#8b5cf6"),
                                        ("Розовый", "#ec4899"),
                                        ("Оранжевый", "#f97316"),
                                        ("Красный", "#ef4444"),
                                    ];
                                    changed |= color_picker(
                                        ui,
                                        &mut s.accent_color,
                                        &ACCENT_PRESETS,
                                        [0x1d, 0xb9, 0x54],
                                        "#1db954",
                                    );
                                    ui.label(
                                        RichText::new(
                                            "Можно выбрать готовый цвет, открыть палитру или \
                                             вписать HEX-код. Цвет применяется сразу.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    if parse_hex_color(&s.accent_color).is_none() {
                                        ui.label(
                                            RichText::new(
                                                "HEX-код не распознан — останется прежний цвет.",
                                            )
                                            .size(11.5)
                                            .color(warn_col()),
                                        );
                                    }
                                }
                                SettingsCat::System => {
                                    changed |= ui
                                        .checkbox(&mut s.close_to_tray, "Закрывать окно в трей")
                                        .changed();
                                    ui.label(
                                        RichText::new(
                                            "Медиа-клавиши (играть/пауза, следующий, предыдущий) и значок в трее \
                                             работают всегда. Правый клик по значку — мини-плеер, управление и выход.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                    ui.add_space(8.0);
                                    changed |= ui
                                        .checkbox(&mut s.discord_rpc, "Discord Rich Presence")
                                        .on_hover_text(
                                            "Показывать в профиле Discord, что сейчас играет: \
                                             «spotylite · Исполнитель» и время трека.",
                                        )
                                        .changed();
                                    ui.horizontal(|ui| {
                                        ui.add_enabled_ui(s.discord_rpc, |ui| {
                                            ui.label(
                                                RichText::new("Application ID:")
                                                    .size(12.0)
                                                    .color(muted()),
                                            );
                                            changed |= ui
                                                .add(
                                                    egui::TextEdit::singleline(
                                                        &mut s.discord_client_id,
                                                    )
                                                    .desired_width(190.0)
                                                    .font(FontId::monospace(12.0))
                                                    .text_color(txt())
                                                    .hint_text("числовой ID приложения"),
                                                )
                                                .on_hover_text(
                                                    "Application ID из Discord Developer Portal \
                                                     (создай приложение — ID в разделе General Information).",
                                                )
                                                .changed();
                                        });
                                    });
                                    ui.label(
                                        RichText::new(
                                            "Нужен запущенный Discord и Application ID созданного \
                                             приложения. Статус появится при воспроизведении.",
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                }
                                SettingsCat::About => {
                                    ui.horizontal(|ui| {
                                        let new_btn = egui::Button::new(
                                            RichText::new("Что нового").size(13.0).color(txt()),
                                        )
                                        .fill(card())
                                        .corner_radius(8)
                                        .min_size(Vec2::new(120.0, 28.0));
                                        if ui
                                            .add(new_btn)
                                            .on_hover_text("История версий spotylite")
                                            .clicked()
                                        {
                                            self.navigate(View::New);
                                        }
                                        ui.add_space(8.0);
                                        // Иконка гитхаба: настоящий силуэт Octocat из assets/.
                                        if self.github_tex.is_none() {
                                            self.github_tex = decode_texture(
                                                ui.ctx(),
                                                "github-icon",
                                                GITHUB_ICON,
                                            );
                                        }
                                        if let Some(tex) = &self.github_tex {
                                            if github_btn(ui, 26.0, tex)
                                                .on_hover_text("Мой GitHub")
                                                .clicked()
                                            {
                                                ui.ctx().open_url(egui::OpenUrl {
                                                    url: "https://github.com/Tynfolz".to_string(),
                                                    new_tab: true,
                                                });
                                            }
                                        }
                                    });
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(format!(
                                            "spotylite v{}",
                                            update::CURRENT_VERSION
                                        ))
                                        .size(12.0)
                                        .color(muted()),
                                    );
                                }
                            }
                        });
                },
            );
        });
        self.settings_cat = cat;

        if changed {
            let old_links = year_link_ids(&self.settings.year_links);
            let new_links = year_link_ids(&s.year_links);
            self.settings = s;
            self.settings_dirty = Some(Instant::now());
            // Основной цвет и акцент применяем сразу, не дожидаясь сохранения на диск.
            set_main(&self.settings.main_color);
            set_accent(&self.settings.accent_color);
            if old_links != new_links {
                self.req(api::Req::YearPlaylists(new_links));
            }
        }
        if restart {
            // Перезапуск с чистым токеном: только так Spotify выдаст новое
            // разрешение на создание плейлистов.
            self.settings.save();
            oauth::clear();
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).spawn();
            }
            self.quitting = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        let sections = self.home_sections.clone();
        let playlists = self.playlists.clone();
        let s = self.settings.clone();
        let mut picked: Option<(String, String)> = None;
        let mut local_pick: Option<(String, String, Vec<api::Track>)> = None;
        let mut shown_sections = 0usize;

        ui.add_space(6.0);
        if !self.profile.name.is_empty() {
            ui.label(
                RichText::new(format!("Привет, {}!", self.profile.name))
                    .size(18.0)
                    .color(txt()),
            );
            ui.add_space(10.0);
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("home")
            .show(ui, |ui| {
                for sec in &sections {
                    if sec.items.is_empty() {
                        continue;
                    }
                    // Категории можно отключить в настройках.
                    let visible = match sec.title.as_str() {
                        "Плейлисты дня" => s.show_daily,
                        "Плейлисты года" => s.show_years,
                        _ => true,
                    };
                    if !visible {
                        continue;
                    }
                    shown_sections += 1;
                    ui.label(
                        RichText::new(&sec.title)
                            .size(15.0)
                            .strong()
                            .color(txt()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
                        for it in &sec.items {
                            if self.home_card(ui, it) {
                                if it.tracks.is_empty() {
                                    picked = Some((it.pl.id.clone(), it.pl.name.clone()));
                                } else {
                                    // Настоящий микс Spotify хранит свой id — тогда
                                    // играем его контекстом; у локальной подборки id нет.
                                    let view_id = if it.pl.id.starts_with("local:") {
                                        "local".to_string()
                                    } else {
                                        it.pl.id.clone()
                                    };
                                    local_pick = Some((
                                        view_id,
                                        it.pl.name.clone(),
                                        it.tracks.clone(),
                                    ));
                                }
                            }
                        }
                    });
                    ui.add_space(16.0);
                }

                if s.show_mine {
                    ui.label(
                        RichText::new("Твои плейлисты")
                            .size(15.0)
                            .strong()
                            .color(txt()),
                    );
                    ui.add_space(6.0);
                    for pl in &playlists {
                        self.want_image(pl.image.clone());
                        let (rect, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 56.0),
                            Sense::click(),
                        );
                        let p = ui.painter();
                        if resp.hovered() {
                            p.rect_filled(rect, CornerRadius::same(8), card_hover());
                        }
                        let img = Rect::from_min_size(
                            egui::pos2(rect.left() + 10.0, rect.center().y - 20.0),
                            Vec2::splat(40.0),
                        );
                        let tex_id = pl
                            .image
                            .as_deref()
                            .and_then(|u| self.tex(u))
                            .map(|t| t.id());
                        match tex_id {
                            Some(tex) => p.image(tex, img, uv_full(), Color32::WHITE),
                            None => p.rect_filled(img, CornerRadius::same(6), card_hover()),
                        };
                        p.text(
                            egui::pos2(img.right() + 12.0, rect.center().y - 8.0),
                            Align2::LEFT_CENTER,
                            &pl.name,
                            FontId::proportional(14.0),
                            txt(),
                        );
                        p.text(
                            egui::pos2(img.right() + 12.0, rect.center().y + 10.0),
                            Align2::LEFT_CENTER,
                            if pl.total > 0 {
                                format!("{} треков", pl.total)
                            } else {
                                "Плейлист".to_string()
                            },
                            FontId::proportional(11.5),
                            muted(),
                        );
                        if resp.clicked() {
                            picked = Some((pl.id.clone(), pl.name.clone()));
                        } else if resp.secondary_clicked() {
                            self.open_pl_menu(ui.ctx(), pl);
                        }
                    }
                }
                if shown_sections == 0 && !s.show_mine {
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new(
                            "Все разделы скрыты. Включи нужные в «Настройках».",
                        )
                        .size(14.0)
                        .color(muted()),
                    );
                }
            });

        if let Some((id, name)) = picked {
            self.navigate(View::Playlist(id, name));
        } else if let Some((view_id, name, tracks)) = local_pick {
            // Треки уже здесь — из кэша/собственной подборки.
            if self.view != View::Playlist(view_id.clone(), name.clone()) {
                self.history.push(self.view.clone());
                if self.history.len() > 32 {
                    self.history.remove(0);
                }
            }
            self.err = None;
            self.artist = None;
            self.view = View::Playlist(view_id, name);
            self.tracks = tracks;
            self.loading = false;
        }
    }

    /// Карточка подборки Spotify на главной: обложка, название, подпись.
    fn home_card(&mut self, ui: &mut egui::Ui, it: &api::HomeItem) -> bool {
        let pl = &it.pl;
        self.want_image(pl.image.clone());
        let w = 128.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 166.0), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(10), card());
        }
        let cover = Rect::from_min_size(
            egui::pos2(rect.left() + 4.0, rect.top() + 4.0),
            Vec2::splat(w - 8.0),
        );
        let tex_id = pl
            .image
            .as_deref()
            .and_then(|u| self.tex(u))
            .map(|t| t.id());
        match tex_id {
            Some(tex) => {
                p.image(tex, cover, uv_full(), Color32::WHITE);
            }
            None => {
                p.rect_filled(cover, CornerRadius::same(8), card_hover());
                let letter: String = pl.name.chars().take(1).collect();
                p.text(
                    cover.center(),
                    Align2::CENTER_CENTER,
                    letter,
                    FontId::proportional(34.0),
                    muted(),
                );
            }
        };
        let max_chars = 17;
        let mut name: String = pl.name.chars().take(max_chars).collect();
        if pl.name.chars().count() > max_chars {
            name.push('…');
        }
        p.text(
            egui::pos2(rect.left() + 6.0, cover.bottom() + 10.0),
            Align2::LEFT_TOP,
            name,
            FontId::proportional(12.5),
            txt(),
        );
        p.text(
            egui::pos2(rect.left() + 6.0, cover.bottom() + 28.0),
            Align2::LEFT_TOP,
            if it.tracks.is_empty() {
                "Подборка Spotify".to_string()
            } else {
                format!("{} треков", pl.total)
            },
            FontId::proportional(10.5),
            muted(),
        );
        let clicked = resp.clicked();
        let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        clicked
    }

    fn track_row(&mut self, ui: &mut egui::Ui, i: usize, t: &api::Track) -> bool {
        // обложку просим только для строк, которые реально видны
        self.want_image(t.image.clone());
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 52.0),
            Sense::click(),
        );
        let cy = rect.center().y;
        let liked = self.liked.contains(&t.uri);
        let heart =
            Rect::from_center_size(egui::pos2(rect.right() - 62.0, cy), Vec2::splat(24.0));
        let hresp = ui.interact(
            heart,
            ui.id().with(("like_row", i, t.uri.as_str())),
            Sense::click(),
        );
        let p = ui.painter();
        let is_cur = self.now.as_ref().map(|n| n.uri == t.uri).unwrap_or(false);
        if is_cur {
            p.rect_filled(rect, CornerRadius::same(8), card());
        } else if resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(8), row_hover());
        }
        p.text(
            egui::pos2(rect.left() + 20.0, cy),
            Align2::CENTER_CENTER,
            format!("{}", i + 1),
            FontId::proportional(12.5),
            muted(),
        );
        let img = Rect::from_min_size(egui::pos2(rect.left() + 40.0, cy - 19.0), Vec2::splat(38.0));
        if let Some(url) = &t.image {
            if let Some(tex) = self.tex(url) {
                p.image(tex.id(), img, uv_full(), Color32::WHITE);
            } else {
                p.rect_filled(img, CornerRadius::same(5), card_hover());
            }
        } else {
            p.rect_filled(img, CornerRadius::same(5), card_hover());
        }
        // Текст обрезаем, чтобы длинные названия не заезжали на лайк и время.
        let tp = p.with_clip_rect(Rect::from_min_max(
            egui::pos2(img.right() + 12.0, rect.top()),
            egui::pos2(heart.left() - 8.0, rect.bottom()),
        ));
        tp.text(
            egui::pos2(img.right() + 12.0, cy - 8.0),
            Align2::LEFT_CENTER,
            &t.name,
            FontId::proportional(14.0),
            if is_cur { accent() } else { txt() },
        );
        // Имена исполнителей под названием трека кликабельны по отдельности:
        // клик открывает именно выбранного исполнителя, а не первого.
        let artist_rect = Rect::from_min_max(
            egui::pos2(img.right() + 12.0, cy + 1.0),
            egui::pos2(heart.left() - 8.0, cy + 19.0),
        );
        let mut clicked_artist: Option<(String, String)> = None;
        let mut want_menu = false;
        let artists = t.artist_list();
        if !artists.is_empty() {
            let font = FontId::proportional(11.5);
            let clip = Rect::from_min_max(
                egui::pos2(img.right() + 12.0, artist_rect.top()),
                egui::pos2(heart.left() - 12.0, artist_rect.bottom()),
            );
            let comma_w = ui
                .painter()
                .layout_no_wrap(", ".to_string(), font.clone(), muted())
                .size()
                .x;
            let mut x = img.right() + 12.0;
            for (ai, (name, aid)) in artists.iter().enumerate() {
                let w = ui
                    .painter()
                    .layout_no_wrap(name.clone(), font.clone(), muted())
                    .size()
                    .x;
                let seg = Rect::from_min_max(
                    egui::pos2(x, artist_rect.top()),
                    egui::pos2(x + w, artist_rect.bottom()),
                );
                let visible = seg.intersect(clip);
                if visible.width() <= 0.0 {
                    break;
                }
                let aresp = ui
                    .interact(
                        visible,
                        ui.id().with(("artist_row", i, t.uri.as_str(), ai)),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                tp.text(
                    egui::pos2(x, cy + 10.0),
                    Align2::LEFT_CENTER,
                    name,
                    font.clone(),
                    if aresp.hovered() { txt() } else { muted() },
                );
                if aresp.clicked() {
                    clicked_artist = Some((aid.clone(), name.clone()));
                }
                if aresp.secondary_clicked() {
                    want_menu = true;
                }
                x += w;
                if ai + 1 < artists.len() {
                    tp.text(
                        egui::pos2(x, cy + 10.0),
                        Align2::LEFT_CENTER,
                        ", ",
                        font.clone(),
                        muted(),
                    );
                    x += comma_w;
                }
            }
        }
        let hcol = if liked {
            accent()
        } else if hresp.hovered() {
            txt()
        } else {
            muted()
        };
        p.text(
            heart.center(),
            Align2::CENTER_CENTER,
            "♥",
            FontId::proportional(16.0),
            hcol,
        );
        p.text(
            egui::pos2(rect.right() - 12.0, cy),
            Align2::RIGHT_CENTER,
            fmt_time(t.duration_ms),
            FontId::proportional(12.0),
            muted(),
        );
        let over_heart = resp
            .interact_pointer_pos()
            .map(|pos| heart.contains(pos))
            .unwrap_or(false);
        if want_menu || resp.secondary_clicked() || hresp.secondary_clicked() {
            self.open_track_menu(ui.ctx(), t, None);
            return false;
        }
        if let Some((aid, name)) = clicked_artist {
            if !name.is_empty() {
                self.navigate(View::Artist(aid, name));
                return false;
            }
        }
        if hresp.clicked() || (resp.clicked() && over_heart) {
            self.req(api::Req::ToggleLike(t.uri.clone(), !liked));
            return false;
        }
        resp.clicked()
    }

    fn shown_pos(&self) -> u32 {
        if self.playing {
            let extra = self.pos_at.elapsed().as_millis() as u64;
            let p = self.pos as u64 + extra;
            let cap = if self.dur > 0 { self.dur as u64 } else { p };
            p.min(cap) as u32
        } else {
            self.pos
        }
    }

    /// Текущая строка текста для мини-плеера (нужен синхронизированный текст).
    fn current_lyric(&self) -> Option<String> {
        let lyr = self.lyrics.as_ref()?;
        if !lyr.synced || lyr.lines.is_empty() {
            return None;
        }
        let played = self.shown_pos() as i64 + 120;
        let mut cur: Option<&str> = None;
        for l in &lyr.lines {
            if l.ms as i64 <= played {
                cur = Some(l.text.as_str());
            } else {
                break;
            }
        }
        cur.map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn cmd_device(&mut self) -> Option<String> {
        if self.device_id.is_none() {
            self.err = Some(
                "Звук ещё не подключён: открой Spotify и выбери устройство «Spotylite»".into(),
            );
        }
        self.device_id.clone()
    }

    /// Запросить состояние плеера сразу после действия пользователя, не дожидаясь
    /// обычного интервала опроса (он специально редкий, чтобы беречь квоту).
    fn poll_soon(&mut self) {
        self.last_poll = Instant::now() - Duration::from_secs(60);
    }

    /// «Играть следующим»: поставить трек в начало локальной очереди.
    /// Сам Spotify вставляет в очередь только в конец, поэтому порядок
    /// держим поверх него: при смене трека `pump` сам запустит нужный.
    fn play_next_local(&mut self, t: &api::Track) {
        self.queue.retain(|q| q.uri != t.uri);
        self.queue.insert(0, t.clone());
        self.queue_local = true;
        self.queue_force = None;
        self.queue_stop = false;
        self.toast(format!("Играет следующим: {} — {}", t.name, t.artists));
    }

    /// «В очередь»: добавить трек в конец локального списка очереди.
    fn add_to_queue_local(&mut self, t: &api::Track) {
        self.queue.retain(|q| q.uri != t.uri);
        self.queue.push(t.clone());
        self.queue_local = true;
        self.queue_force = None;
        self.queue_stop = false;
    }

    /// Убрать трек из очереди (правый клик по строке панели «Очередь»).
    /// Spotify Web API не умеет удалять из очереди, поэтому ведём локальный
    /// список: убранный трек пропускается через `force_queue_front`.
    fn remove_from_queue(&mut self, idx: Option<usize>, uri: &str) {
        let pos = match idx {
            Some(i) if i < self.queue.len() && self.queue[i].uri == uri => Some(i),
            _ => self.queue.iter().position(|q| q.uri == uri),
        };
        let Some(pos) = pos else {
            return;
        };
        self.queue.remove(pos);
        self.queue_local = true;
        self.queue_force = None;
        if self.queue.is_empty() {
            // Убрали всё, что было дальше: остановимся после текущего трека.
            self.queue_stop = true;
            self.toast("Очередь пуста — после этого трека воспроизведение остановится");
        } else {
            self.toast("Убрано из очереди");
        }
    }

    /// «Очистить очередь»: убрать все следующие треки и остановиться,
    /// когда доиграет текущий.
    fn clear_queue(&mut self) {
        if self.queue.is_empty() && !self.queue_stop {
            self.toast("Очередь уже пуста");
            return;
        }
        self.queue.clear();
        self.queue_local = true;
        self.queue_force = None;
        self.queue_dragging = None;
        self.queue_stop = true;
        self.toast("Очередь очищена — после этого трека воспроизведение остановится");
    }

    /// Принудительно запустить первый трек локальной очереди (Spotify сам
    /// переключился на другой трек). Возвращает `true`, если запуск отправлен.
    fn force_queue_front(&mut self) -> bool {
        let Some(device) = self.device_id.clone() else {
            return false;
        };
        let Some(front) = self.queue.first().cloned() else {
            return false;
        };
        let uris: Vec<String> = self.queue.iter().take(100).map(|t| t.uri.clone()).collect();
        self.queue_stop = false;
        self.queue.remove(0);
        if self.queue.is_empty() {
            self.queue_local = false;
        }
        self.dj = false;
        self.pending_confirm = None;
        self.now = Some(front.clone());
        self.dur = front.duration_ms.max(1);
        self.pos = 0;
        self.pos_at = Instant::now();
        self.playing = true;
        self.playback_ours = true;
        self.want_image(front.image_big.clone());
        self.heard.push_back(front.uri.clone());
        while self.heard.len() > 60 {
            self.heard.pop_front();
        }
        self.push_recent(&front);
        self.queue_force = Some((front.uri.clone(), Instant::now()));
        self.upcoming_at = Instant::now() - Duration::from_secs(60);
        self.ctrl(api::Req::Play {
            device,
            uris: Some(uris),
            context: None,
            offset_pos: Some(0),
            offset_uri: None,
        });
        self.poll_soon();
        true
    }

    /// Запросить очередь у Soloist в фоне (Web API из РФ отдаёт 403).
    fn refresh_queue(&mut self) {
        self.queue_loading = true;
        let tx = self.queue_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let items = player::queue_upcoming(40)
                .unwrap_or_default()
                .into_iter()
                .map(Self::track_from_queue_item)
                .collect::<Vec<_>>();
            let _ = tx.send(items);
            ctx.request_repaint();
        });
    }

    /// «Недавно» — локальная история: Spotify из России список не отдаёт.
    fn refresh_recent(&mut self) {
        let mut merged = self.recent.clone();
        for t in load_recent() {
            if !merged.iter().any(|m| m.uri == t.uri) {
                merged.push(t);
            }
        }
        merged.truncate(60);
        self.recent = merged;
    }

    /// Запомнить трек в локальной истории.
    fn push_recent(&mut self, t: &api::Track) {
        if self.recent.first().map(|r| r.uri == t.uri).unwrap_or(false) {
            return;
        }
        self.recent.retain(|r| r.uri != t.uri);
        self.recent.insert(0, t.clone());
        self.recent.truncate(60);
        save_recent(&self.recent);
    }

    /// Текст текущей песни с lrclib.net (тянется в фоне, не блокирует плеер).
    fn refresh_lyrics(&mut self) {
        let Some(t) = self.now.clone() else {
            return;
        };
        if self.lyrics_loading {
            return;
        }
        if self
            .lyrics
            .as_ref()
            .map(|l| l.uri == t.uri)
            .unwrap_or(false)
        {
            return;
        }
        self.lyrics_loading = true;
        self.mreq(api::Req::Lyrics {
            uri: t.uri,
            title: t.name,
            artist: t.artists,
            album: t.album,
            duration_ms: t.duration_ms,
        });
    }

    /// Если открыт «Текст» или экран «Сейчас играет», держим текст в соответствии
    /// с текущим треком.
    fn maybe_lyrics(&mut self) {
        let wants = (self.queue_open && self.panel == PanelTab::Lyrics)
            || self.mini_open
            || is_stage(&self.view);
        if !wants || self.lyrics_loading {
            return;
        }
        let Some(t) = self.now.clone() else {
            return;
        };
        let fresh = self
            .lyrics
            .as_ref()
            .map(|l| l.uri == t.uri)
            .unwrap_or(false);
        if !fresh {
            self.refresh_lyrics();
        }
    }

    /// Правая панель «Очередь».
    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let (title, hint) = match self.panel {
            PanelTab::Queue => (
                "Очередь",
                "Дальше по очереди · тяни, чтобы поменять порядок · ПКМ — убрать из очереди",
            ),
            PanelTab::Recent => ("Недавно", "История этого приложения"),
            PanelTab::Lyrics => ("Текст песни", "Слова текущего трека"),
        };
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(19.0).strong().color(txt()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("✕")
                    .on_hover_text("Скрыть панель")
                    .clicked()
                {
                    self.queue_open = false;
                }
                if ui
                    .small_button("Обновить")
                    .on_hover_text("Перечитать список")
                    .clicked()
                {
                    match self.panel {
                        PanelTab::Queue => self.refresh_queue(),
                        PanelTab::Recent => self.refresh_recent(),
                        PanelTab::Lyrics => self.refresh_lyrics(),
                    }
                }
                if self.panel == PanelTab::Queue && !self.queue.is_empty() {
                    if ui
                        .small_button("Очистить")
                        .on_hover_text(
                            "Убрать все следующие треки: когда доиграет текущий, воспроизведение остановится",
                        )
                        .clicked()
                    {
                        self.clear_queue();
                    }
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (tab, label) in [
                (PanelTab::Queue, "Очередь"),
                (PanelTab::Recent, "Недавно"),
                (PanelTab::Lyrics, "Текст"),
            ] {
                let on = self.panel == tab;
                let b = egui::Button::new(
                    RichText::new(label).size(12.0).color(if on {
                        on_accent()
                    } else {
                        muted()
                    }),
                )
                .fill(if on { accent() } else { card() })
                .corner_radius(12)
                .min_size(Vec2::new(0.0, 23.0));
                if ui.add(b).clicked() && !on {
                    self.panel = tab;
                    match tab {
                        PanelTab::Queue => self.refresh_queue(),
                        PanelTab::Recent => self.refresh_recent(),
                        PanelTab::Lyrics => self.refresh_lyrics(),
                    }
                }
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new(hint).size(11.5).color(muted()));
        ui.add_space(8.0);

        match self.panel {
            PanelTab::Queue => self.queue_list(ui),
            PanelTab::Recent => self.recent_list(ui),
            PanelTab::Lyrics => self.lyrics_view(ui),
        }
    }

    /// Строка «обложка + название + исполнитель» для панелей.
    /// `draggable` включает перетаскивание строки (для очереди), `dragged` —
    /// подсветку строки, которую сейчас держат. Возвращает (клик, ответ).
    fn panel_track_row(
        &mut self,
        ui: &mut egui::Ui,
        t: &api::Track,
        clickable: bool,
        draggable: bool,
        dragged: bool,
        queue_idx: Option<usize>,
    ) -> (bool, egui::Response) {
        let url = t.image.clone();
        self.want_image(url.clone());
        let sense = if draggable {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), sense);
        let row_rect = rect.expand2(Vec2::new(4.0, 0.0));
        if dragged {
            ui.painter().rect_filled(row_rect, 6, card_hover());
            ui.painter().rect_stroke(
                row_rect,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, accent()),
                egui::StrokeKind::Inside,
            );
        } else if resp.hovered() && (clickable || draggable) {
            ui.painter().rect_filled(row_rect, 6, card_hover());
        }
        let img = Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + 4.0),
            Vec2::splat(38.0),
        );
        let tex = url
            .as_deref()
            .and_then(|u| self.tex(u))
            .map(|t| t.id());
        match tex {
            Some(id) => {
                ui.painter().image(id, img, uv_full(), Color32::WHITE);
            }
            None => {
                ui.painter()
                    .rect_filled(img, CornerRadius::same(6), card_hover());
            }
        }
        let x = img.right() + 9.0;
        let tp = ui.painter().with_clip_rect(Rect::from_min_max(
            egui::pos2(x, rect.top()),
            egui::pos2(rect.right(), rect.bottom()),
        ));
        tp.text(
            egui::pos2(x, rect.center().y - 9.0),
            Align2::LEFT_CENTER,
            &t.name,
            FontId::proportional(13.0),
            txt(),
        );
        tp.text(
            egui::pos2(x, rect.center().y + 9.0),
            Align2::LEFT_CENTER,
            &t.artists,
            FontId::proportional(11.5),
            muted(),
        );
        if resp.secondary_clicked() {
            self.open_track_menu(ui.ctx(), t, queue_idx);
            return (false, resp);
        }
        if draggable && resp.hovered() {
            ui.ctx().set_cursor_icon(if dragged {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
            let _ = resp.clone().on_hover_text("Перетащи, чтобы изменить порядок");
        }
        if clickable {
            let clicked = resp
                .clone()
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked();
            (clicked, resp)
        } else {
            (false, resp)
        }
    }

    fn queue_list(&mut self, ui: &mut egui::Ui) {
        if self.queue_loading && self.queue.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.spinner();
            });
            return;
        }
        if self.queue.is_empty() {
            ui.label(RichText::new("Очередь пуста").size(13.0).color(muted()));
            return;
        }
        // Фильтр по очереди — выручает, когда впереди десятки треков.
        if self.queue.len() > 3 || !self.queue_filter.trim().is_empty() {
            let filtering = !self.queue_filter.trim().is_empty();
            ui.horizontal(|ui| {
                let btn_w = if filtering { 26.0 } else { 0.0 };
                let w = (ui.available_width() - btn_w - 6.0).max(60.0);
                ui.add_sized(
                    [w, 24.0],
                    egui::TextEdit::singleline(&mut self.queue_filter)
                        .hint_text("Поиск в очереди…")
                        .margin(Vec2::new(8.0, 3.0)),
                );
                if filtering
                    && ui
                        .small_button("×")
                        .on_hover_text("Сбросить фильтр")
                        .clicked()
                {
                    self.queue_filter.clear();
                }
            });
            ui.add_space(6.0);
        }
        let filtering = !self.queue_filter.trim().is_empty();
        let q = self.queue_filter.trim().to_lowercase();
        let items: Vec<(usize, api::Track)> = self
            .queue
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, t)| !filtering || self.track_matches(t, &q))
            .collect();
        if items.is_empty() {
            ui.label(
                RichText::new("Ничего не найдено в очереди")
                    .size(12.5)
                    .color(muted()),
            );
            return;
        }
        if filtering {
            ui.label(
                RichText::new(format!("Найдено {} из {}", items.len(), self.queue.len()))
                    .size(11.5)
                    .color(muted()),
            );
            ui.label(
                RichText::new("Пока идёт поиск, перетаскивание недоступно")
                    .size(11.0)
                    .color(muted()),
            );
            ui.add_space(4.0);
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("queue_scroll")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (idx, t) in &items {
                    let i = *idx;
                    let dragged = self.queue_dragging == Some(i);
                    let (_, resp) =
                        self.panel_track_row(ui, t, false, !filtering, dragged, Some(i));
                    if resp.drag_started() {
                        self.queue_dragging = Some(i);
                    }
                    // Ведём строку за курсором: при наведении на соседнюю
                    // меняем их местами сразу, на ходу (как в левой панели).
                    if let Some(from) = self.queue_dragging {
                        if from != i
                            && resp.contains_pointer()
                            && from < self.queue.len()
                            && i < self.queue.len()
                        {
                            let item = self.queue.remove(from);
                            self.queue.insert(i, item);
                            self.queue_dragging = Some(i);
                            self.queue_local = true;
                            self.queue_force = None;
                        }
                    }
                }
            });
        if self.queue_dragging.is_some() {
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                self.queue_dragging = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
    }

    fn recent_list(&mut self, ui: &mut egui::Ui) {
        if self.recent_loading && self.recent.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.spinner();
            });
            return;
        }
        if self.recent.is_empty() {
            ui.label(
                RichText::new("Пока пусто: включи что-нибудь, и история начнёт собираться.")
                    .size(12.5)
                    .color(muted()),
            );
            return;
        }
        let items = self.recent.clone();
        let mut play: Option<String> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("recent_scroll")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for t in &items {
                    if self.panel_track_row(ui, t, true, false, false, None).0 {
                        play = Some(t.uri.clone());
                    }
                }
            });
        if let Some(uri) = play {
            self.queue_local = false;
            self.queue_force = None;
            if let Some(d) = self.device_id.clone() {
                self.ctrl(api::Req::Play {
                    device: d,
                    uris: Some(vec![uri.clone()]),
                    context: None,
                    offset_pos: None,
                    offset_uri: None,
                });
                self.poll_soon();
                self.toast("Играю из недавних");
            } else {
                self.err =
                    Some("Звук ещё не подключён: выбери устройство в правом нижнем углу".into());
            }
        }
    }

    fn lyrics_view(&mut self, ui: &mut egui::Ui) {
        let now_name = self
            .now
            .as_ref()
            .map(|t| format!("{} — {}", t.name, t.artists))
            .unwrap_or_else(|| "Ничего не играет".to_string());
        ui.label(RichText::new(now_name).size(12.0).color(muted()));
        ui.add_space(8.0);
        let z = self.settings.lyrics_scale.clamp(0.5, 2.5);
        self.lyrics_body(ui, sidebar(), "lyrics_scroll", z);
    }

    /// Содержимое текста песни — общее для правой панели и экрана «Сейчас играет».
    /// `fade` — цвет фона для мягких шторок сверху и снизу.
    fn lyrics_body(&mut self, ui: &mut egui::Ui, fade: Color32, salt: &str, z: f32) {
        if self.lyrics_loading && self.lyrics.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(20.0 * z);
                ui.spinner();
            });
            return;
        }
        let Some(lyr) = self.lyrics.clone() else {
            ui.label(
                RichText::new("Нажми «Обновить», чтобы найти текст этой песни.")
                    .size(12.5 * z)
                    .color(muted()),
            );
            return;
        };
        if lyr.lines.is_empty() {
            ui.label(
                RichText::new("Текст не найден. Он есть не у всех песен — и не всегда в базе.")
                    .size(12.5 * z)
                    .color(muted()),
            );
            return;
        }

        let played = self.shown_pos() as i64;
        let cur = if lyr.synced {
            let mut c: Option<usize> = None;
            for (i, l) in lyr.lines.iter().enumerate() {
                if l.ms as i64 <= played + 120 {
                    c = Some(i);
                } else {
                    break;
                }
            }
            c
        } else {
            None
        };
        // Новая строка — снова центрируем её, даже если пользователь листал сам.
        if self.lyrics_cur != cur {
            self.lyrics_cur = cur;
            self.lyr_free = false;
        }
        // Плавная прокрутка: смещение не прыгает, а подтягивается к строке.
        // Читаем позицию текущей строки прямо из разметки (после `show`),
        // поэтому высоты пустых строк и отступы считаются сами.
        let mut sa = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(salt);
        if salt == "np_lyrics" {
            // На «Виниле» текст идёт без рамки — ползунок прокрутки тоже не нужен.
            sa = sa.scroll_bar_visibility(
                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
            );
        }
        if !self.lyr_free {
            sa = sa.vertical_scroll_offset(self.lyr_scroll);
        }
        let mut cur_center: Option<f32> = None;
        let mut view_center = 0.0;
        let out = sa.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0 * z;
            view_center = ui.clip_rect().center().y;
            for (i, l) in lyr.lines.iter().enumerate() {
                if l.text.trim().is_empty() {
                    ui.add_space(10.0 * z);
                    continue;
                }
                let on = cur == Some(i);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 20.0 * z),
                    Sense::hover(),
                );
                if on {
                    cur_center = Some(rect.center().y);
                    ui.painter().rect_filled(
                        rect,
                        (5.0 * z) as u8,
                        mix_color(bg(), accent(), 0.14),
                    );
                }
                // Дальние строки приглушены — взгляд держится за текущую.
                let col = if on {
                    accent()
                } else if let Some(c) = cur {
                    let a = match (i as isize - c as isize).unsigned_abs() {
                        1 => 0.90,
                        2 => 0.76,
                        3 => 0.60,
                        4 => 0.48,
                        _ => 0.38,
                    };
                    txt().gamma_multiply(a)
                } else {
                    txt()
                };
                ui.painter().with_clip_rect(rect).text(
                    egui::pos2(rect.left() + 2.0 * z, rect.center().y),
                    Align2::LEFT_CENTER,
                    &l.text,
                    FontId::proportional(13.5 * z),
                    col,
                );
            }
        });
        let shown_off = out.state.offset.y;
        if std::env::var_os("SPOTYLITE_LYRIC_DEBUG").is_some() {
            eprintln!(
                "[lyr] free={} scroll={:.1} off={:.1} cc={:?} vc={:.1} content={:.1} view={:.1} cur={:?}",
                self.lyr_free,
                self.lyr_scroll,
                shown_off,
                cur_center,
                view_center,
                out.content_size.y,
                out.inner_rect.height(),
                cur
            );
        }
        // Колесо или перетаскивание ползунка — пользователь листает сам,
        // авто-прокрутка ждёт следующей строки.
        let (wheel, ptr_down, over) = ui.input(|i| {
            (
                i.raw_scroll_delta.y,
                i.pointer.any_down(),
                i.pointer
                    .hover_pos()
                    .map(|p| out.inner_rect.contains(p))
                    .unwrap_or(false),
            )
        });
        if over && (wheel.abs() > 0.0 || (ptr_down && (shown_off - self.lyr_scroll).abs() > 0.5)) {
            self.lyr_free = true;
        }
        if self.lyr_free {
            self.lyr_scroll = shown_off;
        } else if let Some(cc) = cur_center {
            let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
            let target = (self.lyr_scroll + (cc - view_center)).clamp(0.0, max);
            let dt = ui.input(|i| i.stable_dt.min(0.1));
            let k = 1.0 - (-dt / 0.18).exp();
            let d = target - self.lyr_scroll;
            if d.abs() > 0.4 {
                self.lyr_scroll += d * k;
                ui.ctx().request_repaint();
            } else {
                self.lyr_scroll = target;
            }
        }
        // Мягкие «шторки» сверху и снизу — строки не обрываются ножом.
        let e = (24.0 * z).min(out.inner_rect.height() * 0.3);
        if e > 1.0 {
            let l = out.inner_rect.left();
            let r = out.inner_rect.right();
            let t = out.inner_rect.top();
            let b = out.inner_rect.bottom();
            let clear = Color32::from_rgba_unmultiplied(
                fade.r(),
                fade.g(),
                fade.b(),
                0,
            );
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(egui::pos2(l, t), fade);
            mesh.colored_vertex(egui::pos2(r, t), fade);
            mesh.colored_vertex(egui::pos2(l, t + e), clear);
            mesh.colored_vertex(egui::pos2(r, t + e), clear);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 3, 2);
            mesh.colored_vertex(egui::pos2(l, b - e), clear);
            mesh.colored_vertex(egui::pos2(r, b - e), clear);
            mesh.colored_vertex(egui::pos2(l, b), fade);
            mesh.colored_vertex(egui::pos2(r, b), fade);
            mesh.add_triangle(4, 5, 6);
            mesh.add_triangle(5, 7, 6);
            ui.painter().add(egui::Shape::mesh(mesh));
        }
    }

    /// Переключить режим перемешивания: выкл → обычное → умное.
    fn cycle_shuffle(&mut self) {
        if self.dj {
            self.toast("В режиме DJ Spotify сам управляет очередью");
            return;
        }
        let next = match self.shuffle {
            ShuffleMode::Off => ShuffleMode::On,
            ShuffleMode::On => ShuffleMode::Smart,
            ShuffleMode::Smart => ShuffleMode::Off,
        };
        self.shuffle = next;
        self.smart_mark = 0;
        // Если сейчас ничего не играет, команду не шлём —
        // перемешивание применится при старте трека.
        if self.playback_ours {
            if let Some(d) = self.cmd_device() {
                self.ctrl(api::Req::Shuffle(d, next.is_on()));
                self.poll_soon();
            }
        }
        match next {
            ShuffleMode::Off => self.toast("Перемешивание выключено"),
            ShuffleMode::On => self.toast("Обычное перемешивание"),
            ShuffleMode::Smart => {
                self.toast("Умное перемешивание: похожие треки пойдут в очередь")
            }
        }
    }

    fn shuffle_hint(&self) -> &'static str {
        match self.shuffle {
            ShuffleMode::Off => "Перемешивание выключено",
            ShuffleMode::On => "Обычное перемешивание",
            ShuffleMode::Smart => "Умное перемешивание: подмешивает похожие треки",
        }
    }

    /// Выставить громкость (ползунком или кнопкой).
    fn set_volume(&mut self, vol: u8) {
        self.volume = vol;
        self.vol_hold = Some(Instant::now() + Duration::from_secs(2));
        if vol > 0 {
            self.vol_before_mute = vol;
        }
        if let Some(d) = self.cmd_device() {
            self.ctrl(api::Req::SetVolume(d, vol));
        }
    }

    /// Выключить или вернуть звук.
    fn toggle_mute(&mut self) {
        let nv = if self.volume == 0 {
            self.vol_before_mute.max(15)
        } else {
            self.vol_before_mute = self.volume;
            0
        };
        self.set_volume(nv);
    }

    /// Открыть или закрыть вкладку правой панели.
    fn toggle_panel_tab(&mut self, tab: PanelTab) {
        if self.queue_open && self.panel == tab {
            self.queue_open = false;
            return;
        }
        self.queue_open = true;
        self.panel = tab;
        match tab {
            PanelTab::Queue => self.refresh_queue(),
            PanelTab::Lyrics => self.refresh_lyrics(),
            PanelTab::Recent => {}
        }
    }

    fn toggle_device_menu(&mut self) {
        self.dev_open = !self.dev_open;
        if self.dev_open {
            self.ctrl(api::Req::Devices);
        }
    }

    /// Имя текущего устройства вывода.
    fn device_name(&self) -> String {
        self.devices
            .iter()
            .find(|d| Some(d.id.as_str()) == self.device_id.as_deref())
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "не выбрано".to_string())
    }

    /// Всплывающий список устройств вывода (общий для панели и витрин).
    fn device_popup(&mut self, ctx: &egui::Context, bottom_gap: f32) {
        let mut open = true;
        let mut chosen: Option<api::Device> = None;
        let mut reload = false;
        let area = egui::Area::new(egui::Id::new("device_menu"))
            .order(egui::Order::Foreground)
            .anchor(
                egui::Align2::RIGHT_BOTTOM,
                Vec2::new(-18.0, -bottom_gap),
            )
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(menu_panel())
                    .stroke(Stroke::new(1.0_f32, stroke_col()))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_width(248.0);
                        ui.label(
                            RichText::new("Слушать на устройстве").size(11.5).color(muted()),
                        );
                        ui.add_space(6.0);
                        if self.devices.is_empty() {
                            ui.label(
                                RichText::new("Устройства не найдены")
                                    .size(12.5)
                                    .color(muted()),
                            );
                        }
                        for d in &self.devices {
                            let on = self.device_id.as_deref() == Some(d.id.as_str());
                            let label = format!(
                                "{}{}",
                                if on { "● " } else { "   " },
                                d.name
                            );
                            let b = egui::Button::new(
                                RichText::new(label).size(13.0).color(if on {
                                    accent()
                                } else {
                                    txt()
                                }),
                            )
                            .fill(Color32::TRANSPARENT)
                            .corner_radius(6)
                            .min_size(Vec2::new(224.0, 26.0));
                            if ui.add(b).clicked() {
                                chosen = Some(d.clone());
                            }
                        }
                        ui.add_space(4.0);
                        if ui.small_button("Обновить список").clicked() {
                            reload = true;
                        }
                    });
            });
        let rect = area.response.rect;
        if ctx.input(|i| i.pointer.any_pressed()) {
            let inside = ctx
                .input(|i| i.pointer.interact_pos())
                .map(|p| rect.contains(p))
                .unwrap_or(false);
            if !inside {
                open = false;
            }
        }
        if reload {
            self.ctrl(api::Req::Devices);
        }
        if let Some(d) = chosen {
            self.device_id = Some(d.id.clone());
            self.ctrl(api::Req::Transfer(d.id.clone()));
            self.toast(format!("Звук на: {}", d.name));
            self.poll_soon();
            open = false;
        }
        self.dev_open = open;
    }

    /// Все кнопки нижней панели на экране-витрине: перемешивание, DJ, очередь,
    /// текст, мини-плеер, устройство и громкость. Показываются, когда нижняя
    /// панель автоскрыта на витринах.
    fn stage_extra_controls_scaled(
        &mut self,
        ui: &mut egui::Ui,
        centered: bool,
        k: f32,
    ) {
        if centered {
            // Считаем ширину ряда заранее: 6 круглых кнопок, динамик,
            // ползунок и проценты. Если ряд помещается в одну строку,
            // выделяем под него ровно столько места и центрируем.
            let label_w = ui.fonts(|f| {
                f.layout_no_wrap(
                    format!("{}%", self.volume),
                    FontId::proportional(11.0 * k),
                    txt(),
                )
                .size()
                .x
            });
            let row_w =
                (6.0 * 34.0 + 5.0 * 6.0 + 10.0 + 34.0 + 6.0 + 104.0 + 6.0) * k + label_w;
            if ui.available_width() >= row_w + 8.0 {
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(row_w, 34.0 * k),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| self.stage_extra_row(ui, k),
                    );
                });
            } else {
                self.stage_extra_row(ui, k);
            }
        } else {
            self.stage_extra_row(ui, k);
        }
    }

    fn stage_extra_row(&mut self, ui: &mut egui::Ui, k: f32) {
        let sz = 34.0 * k;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0 * k, 6.0 * k);
            // Перемешивание: выкл → обычное → умное.
            let sh = glass_icon_toggle(ui, sz, Icon::Shuffle, self.shuffle.is_on());
            if self.shuffle.is_smart() {
                ui.painter().circle_filled(
                    egui::pos2(
                        sh.rect.right() - 5.0 * k,
                        sh.rect.top() + 6.0 * k,
                    ),
                    2.8 * k,
                    accent(),
                );
            }
            if sh.on_hover_text(self.shuffle_hint()).clicked() {
                self.cycle_shuffle();
            }
            // DJ.
            let dj = glass_glyph_btn(ui, sz, "DJ", self.dj).on_hover_text(
                "DJ: клик — включить Spotify DJ, зажать — открыть чат с DJ",
            );
            self.dj_button(&dj, false);
            // Очередь.
            let q_on = self.queue_open && self.panel == PanelTab::Queue;
            if glass_icon_toggle(ui, sz, Icon::Queue, q_on)
                .on_hover_text("Очередь — что будет играть дальше")
                .clicked()
            {
                self.toggle_panel_tab(PanelTab::Queue);
            }
            // Текст песни.
            let l_on = self.queue_open && self.panel == PanelTab::Lyrics;
            if glass_icon_toggle(ui, sz, Icon::Lyrics, l_on)
                .on_hover_text("Текст песни")
                .clicked()
            {
                self.toggle_panel_tab(PanelTab::Lyrics);
            }
            // Мини-плеер.
            if glass_icon_toggle(ui, sz, Icon::Mini, self.mini_open)
                .on_hover_text("Мини-плеер поверх всех окон (Ctrl+M)")
                .clicked()
            {
                self.toggle_mini();
            }
            // Устройство вывода.
            let cur_name = self.device_name();
            if glass_icon_toggle(ui, sz, Icon::Device, self.dev_open)
                .on_hover_text(format!("Слушать на устройстве: {cur_name}"))
                .clicked()
            {
                self.toggle_device_menu();
            }
            // Громкость: динамик-мьют, ползунок и проценты.
            ui.spacing_mut().item_spacing.x = 10.0 * k;
            let level = volume_level(self.volume);
            let hint = if self.volume == 0 {
                "Включить звук"
            } else {
                "Выключить звук"
            };
            if glass_icon_toggle(ui, sz, Icon::Volume(level), false)
                .on_hover_text(hint)
                .clicked()
            {
                self.toggle_mute();
            }
            ui.spacing_mut().item_spacing.x = 6.0 * k;
            let mut vol = self.volume;
            if glass_volume_slider(ui, &mut vol, k) {
                self.set_volume(vol);
            }
            ui.label(
                RichText::new(format!("{}%", self.volume))
                    .size(11.0 * k)
                    .color(Color32::from_rgb(0xd4, 0xdb, 0xe3)),
            );
        });
    }

    fn player_bar(&mut self, ui: &mut egui::Ui) {
        let height = ui.available_height();
        let total = ui.available_width();
        let left_w = 272.0;
        // Компактный блок громкости: раньше он занимал почти 200 px.
        let vol_w = 206.0;
        let clock_pos = if self.settings.clock {
            Some(self.settings.clock_pos)
        } else {
            None
        };
        // Если часы стоят между волной и громкостью — оставляем для них место,
        // чтобы полоса перемотки не заезжала под время.
        let clock_gap = if clock_pos == Some(ClockPos::BeforeVolume) {
            104.0
        } else {
            0.0
        };
        // Блок управления ставим ровно по центру окна (а не по центру
        // свободного места между блоками) — так кнопки не выглядят сдвинутыми.
        let center_w = (total - 478.0 - clock_gap).clamp(300.0, 672.0);
        let center_left = (total - center_w) / 2.0;

        // Резервируем всю полосу одним прямоугольником, а каждый блок получает
        // собственную фиксированную область. Раньше egui сжимал блоки до ширины
        // содержимого, из-за чего панель «бегала» при смене трека и громкости.
        let (bar, _) = ui.allocate_exact_size(Vec2::new(total, height), Sense::hover());
        let mut artist_click: Option<(String, String)> = None;
        let mut cover_click = false;
        let left_rect = Rect::from_min_size(bar.min, Vec2::new(left_w, height));
        let center_rect = Rect::from_min_size(
            egui::pos2(bar.left() + center_left, bar.top()),
            Vec2::new(center_w, height),
        );
        let vol_rect = Rect::from_min_size(
            egui::pos2(bar.right() - vol_w, bar.top()),
            Vec2::new(vol_w, height),
        );
        ui.spacing_mut().item_spacing.x = 0.0;

        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.add_space(2.0);
                let img_size = 56.0;
                let (img_rect, img_resp) =
                    ui.allocate_exact_size(Vec2::splat(img_size), Sense::click());
                if img_resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Открыть «Сейчас играет»")
                    .clicked()
                {
                    cover_click = true;
                }
                let cover_url = self
                    .now
                    .as_ref()
                    .and_then(|t| t.image_big.clone().or_else(|| t.image.clone()));
                let tex = cover_url
                    .as_deref()
                    .and_then(|u| self.tex(u))
                    .map(|t| t.id());
                if self.dj_talk {
                    // Пока DJ говорит, вместо старой обложки — зелёная плитка.
                    let p = ui.painter();
                    p.rect_filled(
                        img_rect,
                        CornerRadius::same(8),
                        mix_color(bg(), accent(), 0.16),
                    );
                    p.text(
                        img_rect.center(),
                        Align2::CENTER_CENTER,
                        "DJ",
                        FontId::proportional(22.0),
                        accent(),
                    );
                } else {
                    match tex {
                        Some(tex) => ui
                            .painter()
                            .image(tex, img_rect, uv_full(), Color32::WHITE),
                        None => ui.painter().rect_filled(
                            img_rect,
                            CornerRadius::same(8),
                            card_hover(),
                        ),
                    };
                }
                ui.add_space(10.0);
                // Фиксированная ширина текста: короткое или длинное название
                // не должно двигать сердечко и соседние блоки.
                let (text_rect, _) =
                    ui.allocate_exact_size(Vec2::new(150.0, height), Sense::hover());
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(text_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        ui.add_space(((height - 34.0) / 2.0).max(0.0));
                        if self.dj_talk {
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Spotify DJ").size(13.5).strong().color(txt()),
                                )
                                .truncate(),
                            );
                            let t = ui.input(|i| i.time);
                            let dots = match ((t * 2.5) as i64) % 4 {
                                0 => "говорит",
                                1 => "говорит.",
                                2 => "говорит..",
                                _ => "говорит...",
                            };
                            ui.label(RichText::new(dots).size(11.5).color(accent()));
                        } else if let Some(t) = &self.now {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&t.name).size(13.5).strong().color(txt()),
                                )
                                .truncate(),
                            );
                            let artists = t.artist_list();
                            if artists.is_empty() {
                                ui.label(RichText::new(&t.artists).size(11.5).color(muted()));
                            } else {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    for (ai, (aname, aid)) in artists.iter().enumerate() {
                                        if ai > 0 {
                                            ui.label(RichText::new(",").size(11.5).color(muted()));
                                        }
                                        let a = ui.add(
                                            egui::Label::new(
                                                RichText::new(aname).size(11.5).color(muted()),
                                            )
                                            .truncate()
                                            .sense(Sense::click()),
                                        );
                                        if a
                                            .on_hover_text("Открыть исполнителя")
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            artist_click = Some((aid.clone(), aname.clone()));
                                        }
                                    }
                                });
                            }
                        } else {
                            ui.label(
                                RichText::new("Ничего не играет").size(13.0).color(muted()),
                            );
                        }
                    },
                );
                // лайк текущего трека — в фиксированной ячейке справа
                let liked = self
                    .now
                    .as_ref()
                    .map(|t| self.liked.contains(&t.uri))
                    .unwrap_or(false);
                let (like_rect, _) =
                    ui.allocate_exact_size(Vec2::new(26.0, height), Sense::hover());
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(like_rect)
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                    |ui| {
                        ui.add_space(((height - 24.0) / 2.0).max(0.0));
                        // во время речи DJ лайкать нечего — трек «за кадром»
                        if !self.dj_talk && like_btn(ui, 24.0, liked).clicked() {
                            if let Some(t) = self.now.clone() {
                                self.req(api::Req::ToggleLike(t.uri, !liked));
                            }
                        }
                    },
                );
            },
        );

        if cover_click {
            self.navigate(View::NowPlaying);
            return;
        }
        if let Some((id, name)) = artist_click {
            if !name.is_empty() {
                self.navigate(View::Artist(id, name));
            }
        }

        // --- центр: управление и «живая» полоса перемотки ---
        let controls_h = 42.0;
        let wave_h = 32.0;
        let gap = 5.0;
        let block_h = controls_h + gap + wave_h;
        let center_top = ((height - block_h) / 2.0).max(0.0);
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    egui::pos2(center_rect.left(), center_rect.top() + center_top),
                    Vec2::new(center_w, block_h),
                ))
                .layout(egui::Layout::top_down(egui::Align::Center)),
            |ui| {
                let (row, _) =
                    ui.allocate_exact_size(Vec2::new(center_w, controls_h), Sense::hover());
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(row)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        // Справа от «плей» иконок больше, чем слева, — сдвигаем
                        // ряд, чтобы кружок оказался ровно по центру волны.
                        ui.add_space(((center_w - 280.0) / 2.0).max(0.0) + 42.0);
                        let sh = icon_btn_state(ui, 30.0, Icon::Shuffle, self.shuffle.is_on());
                        if self.shuffle.is_smart() {
                            ui.painter().circle_filled(
                                egui::pos2(sh.rect.right() - 3.0, sh.rect.top() + 4.0),
                                2.6,
                                accent(),
                            );
                        }
                        if sh.on_hover_text(self.shuffle_hint()).clicked() {
                            self.cycle_shuffle();
                        }
                        ui.add_space(6.0);
                        if icon_btn(ui, 32.0, Icon::Prev).clicked() {
                            self.skip_track(false);
                        }
                        ui.add_space(8.0);
                        if icon_btn(
                            ui,
                            42.0,
                            if self.playing { Icon::Pause } else { Icon::Play },
                        )
                        .clicked()
                        {
                            self.media_toggle_play();
                        }
                        ui.add_space(8.0);
                        if icon_btn(ui, 32.0, Icon::Next).clicked() {
                            self.skip_track(true);
                        }
                        ui.add_space(8.0);
                        let dj = egui::Button::new(
                            RichText::new("DJ").size(12.5).strong().color(if self.dj {
                                on_accent()
                            } else {
                                muted()
                            }),
                        )
                        .fill(if self.dj {
                            accent()
                        } else {
                            card()
                        })
                        .corner_radius(13)
                        .min_size(Vec2::new(38.0, 26.0));
                        let dj = ui.add(dj).on_hover_text(
                            "DJ: клик — включить Spotify DJ, зажать — открыть чат с DJ",
                        );
                        self.dj_button(&dj, false);
                        ui.add_space(8.0);
                        let q = icon_btn_state(
                            ui,
                            30.0,
                            Icon::Queue,
                            self.queue_open && self.panel == PanelTab::Queue,
                        );
                        if q
                            .on_hover_text("Очередь — что будет играть дальше")
                            .clicked()
                        {
                            self.toggle_panel_tab(PanelTab::Queue);
                        }
                    },
                );
                ui.add_space(gap);
                let (wave_row, _) =
                    ui.allocate_exact_size(Vec2::new(center_w, wave_h), Sense::hover());
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(wave_row)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        let shown = if self.seeking {
                            self.pos
                        } else {
                            self.shown_pos()
                        };
                        // во время речи DJ позиция относится к прошлому треку
                        let (shown_txt, dur_txt) = if self.dj_talk {
                            (String::new(), String::new())
                        } else {
                            (fmt_time(shown), fmt_time(self.dur))
                        };
                        // фиксированная ширина подписей: иначе при перемотке
                        // («9:59» → «10:00») волна прыгает вправо-влево
                        let (t1, _) =
                            ui.allocate_exact_size(Vec2::new(38.0, 14.0), Sense::hover());
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(t1)
                                .layout(egui::Layout::right_to_left(egui::Align::Center)),
                            |ui| {
                                ui.label(RichText::new(shown_txt).size(11.0).color(muted()));
                            },
                        );
                        ui.add_space(8.0);
                        let wave_w = (center_w - 38.0 * 2.0 - 16.0).max(120.0);
                        let (wave_rect, _) =
                            ui.allocate_exact_size(Vec2::new(wave_w, wave_h), Sense::hover());
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(wave_rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            |ui| self.waveform(ui),
                        );
                        ui.add_space(8.0);
                        let (t2, _) =
                            ui.allocate_exact_size(Vec2::new(38.0, 14.0), Sense::hover());
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(t2)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            |ui| {
                                ui.label(RichText::new(dur_txt).size(11.0).color(muted()));
                            },
                        );
                    },
                );
            },
        );

        // --- громкость ---
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(vol_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                ui.add_space(6.0);
                // Ширина подписи фиксирована, иначе при протяжке «100%» → «5%»
                // ползунок уезжает из-под курсора.
                let (pct_rect, _) =
                    ui.allocate_exact_size(Vec2::new(34.0, 18.0), Sense::hover());
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(pct_rect)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        ui.label(
                            RichText::new(format!("{}%", self.volume))
                                .size(10.5)
                                .color(muted()),
                        );
                    },
                );
                ui.add_space(4.0);
                let mut vol = self.volume;
                if volume_slider(ui, &mut vol) {
                    self.set_volume(vol);
                }
                ui.add_space(4.0);
                let level = volume_level(self.volume);
                let hint = if self.volume == 0 {
                    "Включить звук"
                } else {
                    "Выключить звук"
                };
                if icon_btn(ui, 22.0, Icon::Volume(level))
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.toggle_mute();
                }
                ui.add_space(6.0);
                let cur_name = self.device_name();
                let ly = icon_btn_state(
                    ui,
                    30.0,
                    Icon::Lyrics,
                    self.queue_open && self.panel == PanelTab::Lyrics,
                );
                if ly.on_hover_text("Текст песни").clicked() {
                    self.toggle_panel_tab(PanelTab::Lyrics);
                }
                ui.add_space(6.0);
                let mini = icon_btn_state(ui, 30.0, Icon::Mini, self.mini_open);
                if mini
                    .on_hover_text("Мини-плеер поверх всех окон (Ctrl+M)")
                    .clicked()
                {
                    self.toggle_mini();
                }
                ui.add_space(6.0);
                if icon_btn_state(ui, 24.0, Icon::Device, self.dev_open)
                    .on_hover_text(format!("Слушать на устройстве: {cur_name}"))
                    .clicked()
                {
                    self.dev_open = !self.dev_open;
                    if self.dev_open {
                        self.ctrl(api::Req::Devices);
                    }
                }
            },
        );

        // --- часы (положение выбирается в настройках) ---
        if let Some(pos) = clock_pos {
            let p = ui.painter();
            match pos {
                ClockPos::TopRight => {}
                ClockPos::AboveTrack => {
                    // Над названием трека, в нижней панели.
                    let r = Rect::from_min_size(
                        egui::pos2(bar.left() + 68.0, bar.top() + 2.0),
                        Vec2::new(left_w - 74.0, 20.0),
                    );
                    paint_clock(p, r, egui::Align::Min, 13.0, 11.0, true, true);
                }
                ClockPos::BeforeVolume => {
                    // Слева от громкости, между полосой перемотки и ползунком.
                    let r = Rect::from_min_size(
                        egui::pos2(vol_rect.left() - 102.0, bar.top()),
                        Vec2::new(94.0, height),
                    );
                    paint_clock(p, r, egui::Align::Max, 20.0, 9.5, false, true);
                }
                ClockPos::AboveVolume => {
                    let r = Rect::from_min_size(
                        egui::pos2(vol_rect.left(), bar.top() + 2.0),
                        Vec2::new(vol_w - 8.0, 30.0),
                    );
                    paint_clock(p, r, egui::Align::Max, 14.0, 9.0, false, true);
                }
                ClockPos::BelowVolume => {
                    let r = Rect::from_min_size(
                        egui::pos2(vol_rect.left(), bar.bottom() - 32.0),
                        Vec2::new(vol_w - 8.0, 28.0),
                    );
                    paint_clock(p, r, egui::Align::Max, 14.0, 9.0, false, true);
                }
            }
        }
    }

    /// Перемотка в виде «прыгающих» линий: как эквалайзер, который
    /// танцует в такт музыке. Клик или протяжка по линиям — перемотка.
    fn waveform(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().max(120.0);
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click_and_drag());
        let dur = self.dur.max(1);

        if resp.is_pointer_button_down_on() {
            if let Some(p) = resp.interact_pointer_pos() {
                let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                self.seeking = true;
                self.pos = (f * dur as f32) as u32;
                self.pos_at = Instant::now();
            }
        }
        if resp.clicked() || resp.drag_stopped() {
            self.seeking = false;
            self.seek_until = Some(Instant::now() + Duration::from_secs(2));
            self.pos_at = Instant::now();
            let ms = self.pos;
            if let Some(d) = self.cmd_device() {
                self.ctrl(api::Req::Seek(d, ms));
                self.poll_soon();
            }
        }

        let played_ms = if self.seeking { self.pos } else { self.shown_pos() };
        let frac = (played_ms as f32 / dur as f32).clamp(0.0, 1.0);
        let t = ui.input(|i| i.time) as f32;
        let n = ((rect.width() / 5.0) as usize).clamp(28, 160);
        let step = rect.width() / n as f32;
        let bw = (step * 0.55).clamp(1.4, 3.0);
        let max_h = rect.height() - 4.0;

        // «Такт» считаем по позиции трека, а не по времени окна — тогда
        // удар совпадает с музыкальным временем (≈114 BPM).
        let secs = played_ms as f32 / 1000.0;
        let beat = (secs * (114.0 / 60.0)).fract();
        let kick = if self.playing { (-beat * 7.5).exp() } else { 0.0 };
        let live = self.vis.live();

        let painter = ui.painter();
        for i in 0..n {
            let fi = i as f32 / (n.max(2) - 1) as f32;
            let x = rect.left() + step * (i as f32 + 0.5);
            let seed = hash01(i.wrapping_mul(7919).wrapping_add(13) as u32);
            let phase = seed * std::f32::consts::TAU;

            // разные палочки отвечают за разные звуки: слева бас и бочка,
            // в середине голос/гитары, справа тарелки и высокие частоты.
            let bass = (1.0 - fi).powf(1.5);
            let mid = 1.0 - (fi * 2.0 - 1.0).abs();
            let treb = fi.powf(1.5);
            let slow = ((t * 2.1 + phase).sin() * 0.5 + 0.5).powi(2);
            let med = ((t * 6.7 + phase * 1.9).sin() * 0.5 + 0.5).powi(3);
            let fast = ((t * 17.0 + phase * 3.3).sin() * 0.5 + 0.5).powi(4);

            let level = if live {
                // настоящий спектр: палочка берёт свою полосу частот
                let p = fi * (visualizer::BANDS - 1) as f32;
                let b0 = p.floor() as usize;
                let b1 = (b0 + 1).min(visualizer::BANDS - 1);
                let bf = p - b0 as f32;
                let v = self.vis.band(b0) * (1.0 - bf) + self.vis.band(b1) * bf;
                (v * 2.2).min(1.0).powf(0.7)
            } else if self.playing {
                let w = bass + mid + treb;
                (bass * (0.35 + 0.80 * kick) * (0.45 + 0.55 * slow)
                    + mid * (0.30 + 0.70 * med)
                    + treb * (0.22 + 0.78 * fast))
                    / w
            } else {
                0.16 + 0.14 * seed
            };
            let silhouette = 0.30 + 0.55 * seed;
            let played = fi <= frac;
            let h = if live && played {
                // Сыгранная часть — настоящий спектр прямо сейчас.
                (max_h * (0.05 + 0.95 * level)).clamp(2.0, max_h)
            } else if live {
                // Ещё не сыгранная — «замерший» силуэт, чтобы полоса не пустела.
                (max_h * silhouette * (0.62 + 0.38 * level)).clamp(3.0, max_h)
            } else {
                (max_h * silhouette * (0.32 + 0.95 * level)).clamp(2.5, max_h)
            };
            let col = if played {
                if self.playing {
                    accent()
                } else {
                    accent_dim()
                }
            } else if resp.hovered() {
                muted()
            } else {
                faint()
            };
            let bar = Rect::from_center_size(egui::pos2(x, rect.center().y), Vec2::new(bw, h));
            painter.rect_filled(bar, CornerRadius::same(1), col);
        }
        // отметка текущей позиции
        let hx = rect.left() + frac * rect.width();
        painter.rect_filled(
            Rect::from_center_size(egui::pos2(hx, rect.center().y), Vec2::new(2.0, rect.height())),
            CornerRadius::same(1),
            txt(),
        );
        if self.playing || resp.hovered() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
}

/// Вертикальный градиент на прямоугольнике (цвета с альфой).
fn paint_vgrad(p: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    p.add(egui::Shape::mesh(mesh));
}

/// Горизонтальный градиент: слева `left`, справа `right`.
fn paint_hgrad(p: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    p.add(egui::Shape::mesh(mesh));
}

/// Радиальное свечение: цвет в центре плавно растворяется к краю круга.
fn paint_radial_glow(
    p: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    inner: Color32,
    outer: Color32,
) {
    let seg = 72usize;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, inner);
    for i in 0..=seg {
        let a = i as f32 / seg as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(
            egui::pos2(center.x + a.cos() * radius, center.y + a.sin() * radius),
            outer,
        );
    }
    for i in 0..seg as u32 {
        mesh.add_triangle(0, i + 1, i + 2);
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Смешивает два цвета: t = 0 → a, t = 1 → b.
fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Полупрозрачный «стеклянный» круг для кнопок поверх фона.
fn paint_glass_circle(p: &egui::Painter, rect: Rect, hovered: bool) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let tint = if hovered {
        Color32::from_rgba_unmultiplied(255, 255, 255, 38)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
    };
    p.circle_filled(c, r, tint);
    p.circle_stroke(
        c,
        r - 0.5,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 34)),
    );
}

/// Круглая кнопка с текстовым глифом (сердце и т.п.) в заданном прямоугольнике.
fn paint_round_glyph(
    p: &egui::Painter,
    rect: Rect,
    glyph: &str,
    active: bool,
    hovered: bool,
) {
    paint_glass_circle(p, rect, hovered);
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let col = if active {
        accent()
    } else if hovered {
        STAGE_TXT
    } else {
        Color32::from_rgb(0xdf, 0xe5, 0xec)
    };
    p.text(
        c,
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(r * 0.95),
        col,
    );
}

/// Кнопка управления (играть/пауза, вперёд/назад) в заданном прямоугольнике:
/// основная — акцентный круг, остальные — «стеклянные» кружки.
fn paint_transport_btn(
    p: &egui::Painter,
    rect: Rect,
    icon: Icon,
    hovered: bool,
    primary: bool,
) {
    let c = rect.center();
    let sz = rect.width().min(rect.height());
    let dark = on_accent();
    if primary {
        let col = if hovered {
            accent_light()
        } else {
            accent()
        };
        p.circle_filled(c, sz * 0.5, col);
        if matches!(icon, Icon::Pause) {
            let bw = sz * 0.10;
            let bh = sz * 0.34;
            for dx in [-bw * 1.1, bw * 1.1] {
                p.rect_filled(
                    Rect::from_center_size(
                        egui::pos2(c.x + dx, c.y),
                        Vec2::new(bw, bh),
                    ),
                    CornerRadius::same(2),
                    dark,
                );
            }
        } else {
            let r = sz * 0.20;
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - r * 0.55, c.y - r),
                    egui::pos2(c.x - r * 0.55, c.y + r),
                    egui::pos2(c.x + r, c.y),
                ],
                dark,
                Stroke::NONE,
            ));
        }
        return;
    }
    paint_glass_circle(p, rect, hovered);
    let col = if hovered {
        Color32::WHITE
    } else {
        Color32::from_rgb(0xdf, 0xe5, 0xec)
    };
    match icon {
        Icon::Next | Icon::Prev => {
            let r = sz * 0.17;
            let dir = if matches!(icon, Icon::Next) { -1.0 } else { 1.0 };
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x + r * 1.1 * dir, c.y - r),
                    egui::pos2(c.x + r * 1.1 * dir, c.y + r),
                    egui::pos2(c.x - r * 0.5 * dir, c.y),
                ],
                col,
                Stroke::NONE,
            ));
            p.rect_filled(
                Rect::from_min_size(
                    egui::pos2(
                        if dir > 0.0 {
                            c.x + r * 1.15
                        } else {
                            c.x - r * 1.45
                        },
                        c.y - r,
                    ),
                    Vec2::new(sz * 0.07, r * 2.0),
                ),
                CornerRadius::same(1),
                col,
            );
        }
        Icon::Shuffle => {
            let r = sz * 0.19;
            let w = Stroke::new(1.7_f32, col);
            p.line_segment(
                [
                    egui::pos2(c.x - r, c.y - r * 0.75),
                    egui::pos2(c.x + r, c.y + r * 0.75),
                ],
                w,
            );
            p.line_segment(
                [
                    egui::pos2(c.x - r, c.y + r * 0.75),
                    egui::pos2(c.x + r, c.y - r * 0.75),
                ],
                w,
            );
        }
        _ => {}
    }
}

/// Кнопка-иконка в «стеклянном» круге для экранов-витрин.
fn glass_icon_btn(ui: &mut egui::Ui, size: f32, icon: Icon, primary: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    paint_transport_btn(ui.painter(), rect, icon, resp.hovered(), primary);
    resp
}

/// Круглая кнопка с глифом (сердце) в потоке egui.
fn glass_glyph_btn(ui: &mut egui::Ui, size: f32, glyph: &str, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    paint_round_glyph(ui.painter(), rect, glyph, active, resp.hovered());
    resp
}

/// Уровень громкости для иконки динамика: 0 — тишина, 1 — тихо, 2 — громко.
fn volume_level(volume: u8) -> u8 {
    if volume == 0 {
        0
    } else if volume < 55 {
        1
    } else {
        2
    }
}

/// Иконка (очередь, «Aa», мини-плеер, устройство, динамик, перемешивание)
/// в «стеклянном» круге — для кнопок на экранах-витринах.
fn paint_glass_icon(
    p: &egui::Painter,
    rect: Rect,
    icon: Icon,
    hovered: bool,
    active: bool,
) {
    paint_glass_circle(p, rect, hovered);
    let c = rect.center();
    let size = rect.width().min(rect.height());
    let col = if active {
        accent()
    } else if hovered {
        Color32::WHITE
    } else {
        Color32::from_rgb(0xdf, 0xe5, 0xec)
    };
    match icon {
        Icon::Shuffle => {
            let r = size * 0.19;
            let w = Stroke::new(1.7_f32, col);
            p.line_segment(
                [
                    egui::pos2(c.x - r, c.y - r * 0.75),
                    egui::pos2(c.x + r, c.y + r * 0.75),
                ],
                w,
            );
            p.line_segment(
                [
                    egui::pos2(c.x - r, c.y + r * 0.75),
                    egui::pos2(c.x + r, c.y - r * 0.75),
                ],
                w,
            );
        }
        Icon::Queue => {
            let r = size * 0.25;
            let w = Stroke::new(1.7_f32, col);
            for (i, y) in [c.y - r * 0.78, c.y, c.y + r * 0.78].iter().enumerate() {
                let len = if i == 2 { r * 1.15 } else { r * 2.0 };
                p.line_segment(
                    [egui::pos2(c.x - r, *y), egui::pos2(c.x - r + len, *y)],
                    w,
                );
            }
        }
        Icon::Lyrics => {
            p.text(
                c,
                Align2::CENTER_CENTER,
                "Aa",
                FontId::proportional(size * 0.42),
                col,
            );
        }
        Icon::Mini => {
            let w = Stroke::new(1.4_f32, col);
            let outer = Rect::from_center_size(c, Vec2::new(size * 0.54, size * 0.42));
            p.rect_stroke(outer, CornerRadius::same(3), w, egui::StrokeKind::Inside);
            let bar = Rect::from_min_max(
                egui::pos2(outer.left() + 3.0, outer.bottom() - size * 0.14),
                egui::pos2(outer.right() - 3.0, outer.bottom() - 3.0),
            );
            p.rect_filled(bar, CornerRadius::same(1), col);
        }
        Icon::Device => {
            let w = Stroke::new(1.4_f32, col);
            let scr = Rect::from_center_size(
                egui::pos2(c.x - size * 0.07, c.y - size * 0.04),
                Vec2::new(size * 0.38, size * 0.27),
            );
            p.rect_stroke(scr, CornerRadius::same(3), w, egui::StrokeKind::Inside);
            p.line_segment(
                [
                    egui::pos2(scr.center().x, scr.bottom()),
                    egui::pos2(scr.center().x, scr.bottom() + size * 0.09),
                ],
                w,
            );
            p.line_segment(
                [
                    egui::pos2(scr.center().x - size * 0.08, scr.bottom() + size * 0.09),
                    egui::pos2(scr.center().x + size * 0.08, scr.bottom() + size * 0.09),
                ],
                w,
            );
            let ph = Rect::from_center_size(
                egui::pos2(c.x + size * 0.26, c.y + size * 0.10),
                Vec2::new(size * 0.16, size * 0.31),
            );
            p.rect_stroke(ph, CornerRadius::same(3), w, egui::StrokeKind::Inside);
        }
        Icon::Volume(level) => {
            let bx = c.x - size * 0.27;
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(bx, c.y - size * 0.10),
                    egui::pos2(bx + size * 0.12, c.y - size * 0.10),
                    egui::pos2(bx + size * 0.29, c.y - size * 0.27),
                    egui::pos2(bx + size * 0.29, c.y + size * 0.27),
                    egui::pos2(bx + size * 0.12, c.y + size * 0.10),
                    egui::pos2(bx, c.y + size * 0.10),
                ],
                col,
                Stroke::NONE,
            ));
            let arc = |r: f32| {
                let mut pts = Vec::new();
                for k in 0..=12 {
                    let a = -0.95 + 1.9 * (k as f32 / 12.0);
                    pts.push(egui::pos2(
                        bx + size * 0.31 + r * a.cos(),
                        c.y + r * a.sin(),
                    ));
                }
                pts
            };
            if level >= 1 {
                p.add(egui::Shape::line(
                    arc(size * 0.19),
                    Stroke::new(1.3_f32, col),
                ));
            }
            if level >= 2 {
                p.add(egui::Shape::line(
                    arc(size * 0.32),
                    Stroke::new(1.3_f32, col),
                ));
            }
            if level == 0 {
                let m = size * 0.075;
                let x0 = c.x + size * 0.22;
                p.line_segment(
                    [
                        egui::pos2(x0 - m, c.y - m),
                        egui::pos2(x0 + m, c.y + m),
                    ],
                    Stroke::new(1.4_f32, col),
                );
                p.line_segment(
                    [
                        egui::pos2(x0 - m, c.y + m),
                        egui::pos2(x0 + m, c.y - m),
                    ],
                    Stroke::new(1.4_f32, col),
                );
            }
        }
        _ => {}
    }
}

/// Кнопка-иконка в «стеклянном» круге с подсветкой активного состояния.
fn glass_icon_toggle(
    ui: &mut egui::Ui,
    size: f32,
    icon: Icon,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    paint_glass_icon(ui.painter(), rect, icon, resp.hovered(), active);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Ползунок громкости для «стеклянных» экранов-витрин.
fn glass_volume_slider(ui: &mut egui::Ui, vol: &mut u8, k: f32) -> bool {
    let (rect, resp) = ui
        .allocate_exact_size(Vec2::new(104.0 * k, 24.0 * k), Sense::click_and_drag());
    let hovered = resp.hovered() || resp.dragged();
    let p = ui.painter();
    let cy = rect.center().y;
    let h_bar = 5.0 * k;
    let bar = Rect::from_min_max(
        egui::pos2(rect.left(), cy - h_bar * 0.5),
        egui::pos2(rect.right(), cy + h_bar * 0.5),
    );
    let rad = (2.0 * k).max(1.0) as u8;
    p.rect_filled(
        bar,
        CornerRadius::same(rad),
        Color32::from_rgba_unmultiplied(255, 255, 255, 46),
    );
    let frac = (*vol as f32 / 100.0).clamp(0.0, 1.0);
    let hx = rect.left() + rect.width() * frac;
    if frac > 0.0 {
        let filled = Rect::from_min_max(
            bar.min,
            egui::pos2(hx.max(bar.left() + 2.0 * k), bar.max.y),
        );
        p.rect_filled(filled, CornerRadius::same(rad), accent());
    }
    p.circle_filled(
        egui::pos2(hx, cy),
        if hovered { 5.5 * k } else { 4.0 * k },
        if hovered {
            Color32::WHITE
        } else {
            Color32::from_rgb(0xe4, 0xe9, 0xef)
        },
    );
    let mut changed = false;
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let nv =
                (((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * 100.0).round() as u8;
            if nv != *vol {
                *vol = nv;
                changed = true;
            }
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    changed
}

/// Заглушка для экранов-витрин, когда ничего не играет.
fn immersive_empty(ui: &mut egui::Ui, hint: &str) {
    ui.add_space(84.0);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new("♫")
                .size(56.0)
                .color(Color32::from_rgba_unmultiplied(255, 255, 255, 70)),
        );
        ui.add_space(6.0);
        ui.label(RichText::new("Ничего не играет").size(22.0).strong().color(STAGE_TXT));
        ui.add_space(4.0);
        ui.label(RichText::new(hint).size(13.0).color(STAGE_MUT));
    });
}

/// Виниловая пластинка-«картинка»: круглая обложка, вращающаяся на `angle`,
/// чёрный обод, бороздки, блик и шпиндель в центре.
fn paint_vinyl(
    p: &egui::Painter,
    rect: Rect,
    tex: Option<egui::TextureId>,
    angle: f32,
    letter: &str,
) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5 - 2.0;
    if r <= 4.0 {
        return;
    }
    // тень под диском
    p.circle_filled(
        egui::pos2(c.x, c.y + r * 0.05),
        r * 1.04,
        Color32::from_rgba_unmultiplied(0, 0, 0, 110),
    );
    // внешний чёрный обод
    p.circle_filled(c, r, Color32::from_rgb(0x0a, 0x0b, 0x0d));
    let rr = r * 0.965;
    // сама обложка: круглый веер с повёрнутыми UV-координатами
    match tex {
        Some(tex_id) => {
            let seg = 96usize;
            let mut mesh = egui::Mesh::default();
            mesh.texture_id = tex_id;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: c,
                uv: egui::pos2(0.5, 0.5),
                color: Color32::WHITE,
            });
            let (sa, ca) = angle.sin_cos();
            for i in 0..=seg {
                let a = i as f32 / seg as f32 * std::f32::consts::TAU;
                let (s, co) = a.sin_cos();
                let pos = egui::pos2(c.x + co * rr, c.y + s * rr);
                // UV поворачиваем в обратную сторону — картинка крутится по часовой.
                let ux = 0.5 + 0.5 * (co * ca + s * sa);
                let uy = 0.5 + 0.5 * (s * ca - co * sa);
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv: egui::pos2(ux, uy),
                    color: Color32::WHITE,
                });
            }
            for i in 0..seg as u32 {
                mesh.add_triangle(0, i + 1, i + 2);
            }
            p.add(egui::Shape::mesh(mesh));
        }
        None => {
            p.circle_filled(c, rr, Color32::from_rgb(0x15, 0x1b, 0x18));
            p.text(
                c,
                Align2::CENTER_CENTER,
                letter,
                FontId::proportional(r * 0.9),
                Color32::from_rgb(0x2c, 0x3a, 0x32),
            );
        }
    }
    // бороздки: тонкие тёмные кольца и одно светлое
    for (k, a) in [(0.99_f32, 60_u8), (0.95, 44), (0.90, 32), (0.85, 26), (0.80, 22)] {
        p.circle_stroke(
            c,
            rr * k,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, a)),
        );
    }
    p.circle_stroke(
        c,
        rr * 0.92,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 14)),
    );
    // блик: полупрозрачный сектор сверху-слева
    let mut pts = Vec::with_capacity(22);
    pts.push(c);
    for i in 0..=20 {
        let a = (-168.0 + 68.0 * i as f32 / 20.0).to_radians();
        pts.push(egui::pos2(c.x + a.cos() * rr, c.y + a.sin() * rr));
    }
    p.add(egui::Shape::convex_polygon(
        pts,
        Color32::from_rgba_unmultiplied(255, 255, 255, 16),
        Stroke::NONE,
    ));
    // тонкий светлый обод по краю картинки и по внешнему кольцу
    p.circle_stroke(
        c,
        rr,
        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 30)),
    );
    p.circle_stroke(
        c,
        r,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 18)),
    );
    // шпиндель
    p.circle_filled(c, r * 0.055, Color32::from_rgb(0x0a, 0x0b, 0x0d));
    p.circle_stroke(
        c,
        r * 0.055,
        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 76)),
    );
    p.circle_filled(c, r * 0.018, Color32::from_rgb(0x9a, 0xa6, 0xb2));
}

/// Тонарм проигрывателя: шарнир справа сверху, трубка и игла на пластинке.
/// По мере воспроизведения игла плавно идёт от края к центру.
fn paint_tonearm(p: &egui::Painter, disc_rect: Rect, progress: f32, playing: bool) {
    let c = disc_rect.center();
    let r = disc_rect.width().min(disc_rect.height()) * 0.5 - 2.0;
    if r <= 40.0 {
        return;
    }
    let pivot = egui::pos2(disc_rect.right() - r * 0.08, disc_rect.top() + r * 0.02);
    let t = if playing {
        0.36 + 0.18 * progress.clamp(0.0, 1.0)
    } else {
        0.27
    };
    let target = egui::pos2(
        pivot.x + (c.x - pivot.x) * t,
        pivot.y + (c.y - pivot.y) * t,
    );
    let dir = (target - pivot).normalized();
    let back = egui::pos2(pivot.x - dir.x * r * 0.085, pivot.y - dir.y * r * 0.085);
    // тень под иглой на пластинке
    p.circle_filled(
        egui::pos2(target.x + 3.0, target.y + 4.0),
        r * 0.055,
        Color32::from_rgba_unmultiplied(0, 0, 0, 70),
    );
    // противовес
    p.circle_filled(back, r * 0.062, Color32::from_rgb(0x3a, 0x40, 0x48));
    p.circle_stroke(
        back,
        r * 0.062,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 46)),
    );
    // трубка
    p.line_segment(
        [pivot, target],
        Stroke::new(r * 0.034, Color32::from_rgb(0x2a, 0x2f, 0x36)),
    );
    p.line_segment(
        [pivot, target],
        Stroke::new(r * 0.014, Color32::from_rgb(0xb9, 0xc2, 0xcc)),
    );
    // головка с иглой
    p.circle_filled(target, r * 0.048, Color32::from_rgb(0x14, 0x17, 0x1b));
    p.circle_stroke(
        target,
        r * 0.048,
        Stroke::new(1.5_f32, Color32::from_rgb(0xd7, 0xdd, 0xe4)),
    );
    p.circle_filled(target, r * 0.016, accent());
    // шарнир
    p.circle_filled(pivot, r * 0.078, Color32::from_rgb(0x1b, 0x1f, 0x25));
    p.circle_stroke(
        pivot,
        r * 0.078,
        Stroke::new(1.5_f32, Color32::from_rgb(0x7c, 0x86, 0x92)),
    );
    p.circle_filled(pivot, r * 0.028, Color32::from_rgb(0xc9, 0xd1, 0xda));
}

/// Слегка наклонённая карточка-«полароид» с обложкой: тень, светлая рамка
/// и повёрнутая картинка (через четырёхугольный mesh).
fn paint_tilted_cover(
    p: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    angle: f32,
    tex: Option<egui::TextureId>,
    letter: &str,
) {
    let (sa, ca) = angle.sin_cos();
    let h = size * 0.5;
    let corner = |c: egui::Pos2, dx: f32, dy: f32| {
        egui::pos2(c.x + dx * ca - dy * sa, c.y + dx * sa + dy * ca)
    };
    // тень
    let sc = egui::pos2(center.x + 10.0, center.y + 18.0);
    let hs = h + 8.0;
    p.add(egui::Shape::convex_polygon(
        vec![
            corner(sc, -hs, -hs),
            corner(sc, hs, -hs),
            corner(sc, hs, hs + 10.0),
            corner(sc, -hs, hs + 10.0),
        ],
        Color32::from_rgba_unmultiplied(0, 0, 0, 96),
        Stroke::NONE,
    ));
    // светлая рамка «полароида»: снизу поле шире
    let fr = 7.0;
    let bottom = 24.0;
    p.add(egui::Shape::convex_polygon(
        vec![
            corner(center, -h - fr, -h - fr),
            corner(center, h + fr, -h - fr),
            corner(center, h + fr, h + bottom),
            corner(center, -h - fr, h + bottom),
        ],
        Color32::from_rgb(0xf1, 0xef, 0xea),
        Stroke::NONE,
    ));
    // сама картинка
    match tex {
        Some(id) => {
            let mut mesh = egui::Mesh::default();
            mesh.texture_id = id;
            for (dx, dy, u, v) in [
                (-h, -h, 0.0, 0.0),
                (h, -h, 1.0, 0.0),
                (h, h, 1.0, 1.0),
                (-h, h, 0.0, 1.0),
            ] {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: corner(center, dx, dy),
                    uv: egui::pos2(u, v),
                    color: Color32::WHITE,
                });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            p.add(egui::Shape::mesh(mesh));
        }
        None => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    corner(center, -h, -h),
                    corner(center, h, -h),
                    corner(center, h, h),
                    corner(center, -h, h),
                ],
                Color32::from_rgb(0x1a, 0x21, 0x1c),
                Stroke::NONE,
            ));
            p.text(
                center,
                Align2::CENTER_CENTER,
                letter,
                FontId::proportional(size * 0.5),
                muted(),
            );
        }
    }
}

/// Тематический фон витрины, нарисованный процедурно: дерево
/// («Винил»), пробковая доска («Постер») или море («Волны»).
fn paint_theme_backdrop(
    p: &egui::Painter,
    rect: Rect,
    kind: BackdropKind,
    time: f32,
    dim: f32,
) {
    match kind {
        BackdropKind::Wood => paint_backdrop_wood(p, rect, false, dim),
        BackdropKind::WoodDark => paint_backdrop_wood(p, rect, true, dim),
        BackdropKind::Board => paint_backdrop_board(p, rect, false, dim),
        BackdropKind::BoardDark => paint_backdrop_board(p, rect, true, dim),
        BackdropKind::Sea => paint_backdrop_sea(p, rect, time, dim),
        BackdropKind::SeaSunset => paint_backdrop_sea_sunset(p, rect, time, dim),
        _ => {}
    }
}

/// «Дерево»: деревянный корпус проигрывателя — доски, волокна,
/// тёплый блик сверху и винтики в углах. Диск и тонарм рисуются поверх.
/// `dark` — тёмный морёный вариант (почти чёрное дерево).
fn paint_backdrop_wood(p: &egui::Painter, rect: Rect, dark: bool, dim: f32) {
    let w = rect.width();
    let h = rect.height();
    let dim = dim.clamp(0.0, 1.0);
    // Ореховый корпус: светлее сверху, темнее снизу. В тёмном варианте —
    // морёное дерево: глубокие тёмно-коричневые тона.
    let (top_col, bot_col) = if dark {
        (Color32::from_rgb(38, 25, 17), Color32::from_rgb(14, 9, 7))
    } else {
        (Color32::from_rgb(74, 46, 27), Color32::from_rgb(36, 22, 13))
    };
    // Плавный переход дерева сверху вниз тоже привязан к общему ползунку
    // затемнения: при 0% корпус ровного тона, без тёмного низа.
    paint_vgrad(p, rect, top_col, mix_color(top_col, bot_col, dim));
    // Доски корпуса: горизонтальные полосы с лёгким перепадом тона и швами.
    let planks = 4usize;
    for i in 0..planks {
        let y0 = rect.top() + h * i as f32 / planks as f32;
        let y1 = rect.top() + h * (i + 1) as f32 / planks as f32;
        let band = Rect::from_min_max(
            egui::pos2(rect.left(), y0),
            egui::pos2(rect.right(), y1),
        );
        let tone = if i % 2 == 0 { 255u8 } else { 0u8 };
        p.rect_filled(
            band,
            0.0,
            Color32::from_rgba_unmultiplied(tone, tone, tone, if dark { 5 } else { 7 }),
        );
        if i > 0 {
            p.line_segment(
                [egui::pos2(rect.left(), y0), egui::pos2(rect.right(), y0)],
                Stroke::new(
                    1.6_f32,
                    Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 96 } else { 74 }),
                ),
            );
            p.line_segment(
                [
                    egui::pos2(rect.left(), y0 + 1.8),
                    egui::pos2(rect.right(), y0 + 1.8),
                ],
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        255,
                        210,
                        160,
                        if dark { 9 } else { 14 },
                    ),
                ),
            );
        }
    }
    // Волокна дерева: длинные волнистые линии двух оттенков.
    let lines = 56usize;
    for i in 0..lines {
        let seed = i as u32 * 13 + 5;
        let base_y = rect.top() + h * (i as f32 + 0.5) / lines as f32;
        let amp = 2.0 + 3.0 * hash01(seed);
        let freq = 0.0035 + 0.003 * hash01(seed + 1);
        let phase = hash01(seed + 2) * std::f32::consts::TAU;
        let bright = i % 2 == 0;
        let col = if bright {
            if dark {
                Color32::from_rgba_unmultiplied(
                    150,
                    112,
                    80,
                    (6.0 + 10.0 * hash01(seed + 3)) as u8,
                )
            } else {
                Color32::from_rgba_unmultiplied(
                    255,
                    205,
                    150,
                    (8.0 + 12.0 * hash01(seed + 3)) as u8,
                )
            }
        } else if dark {
            Color32::from_rgba_unmultiplied(
                0,
                0,
                0,
                (34.0 + 34.0 * hash01(seed + 4)) as u8,
            )
        } else {
            Color32::from_rgba_unmultiplied(
                20,
                10,
                5,
                (24.0 + 24.0 * hash01(seed + 4)) as u8,
            )
        };
        let steps = 32usize;
        let mut pts = Vec::with_capacity(steps + 1);
        for s in 0..=steps {
            let x = rect.left() + w * s as f32 / steps as f32;
            let y = base_y
                + (x * freq + phase).sin() * amp
                + (x * freq * 2.3 + phase * 1.7).sin() * amp * 0.35;
            pts.push(egui::pos2(x, y));
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.0_f32, col)));
    }
    // Тёплый блик сверху-слева, как от лампы над проигрывателем.
    paint_radial_glow(
        p,
        egui::pos2(rect.left() + w * 0.22, rect.top() + h * 0.10),
        w.max(h) * 0.55,
        Color32::from_rgba_unmultiplied(255, 198, 130, if dark { 24 } else { 40 }),
        Color32::from_rgba_unmultiplied(255, 198, 130, 0),
    );
    // Фаска корпуса: тёмная внешняя кромка и светлый внутренний кант.
    p.rect_stroke(
        rect.shrink(2.0),
        CornerRadius::same(14),
        Stroke::new(4.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 92)),
        egui::StrokeKind::Inside,
    );
    p.rect_stroke(
        rect.shrink(11.0),
        CornerRadius::same(10),
        Stroke::new(
            2.0_f32,
            Color32::from_rgba_unmultiplied(255, 220, 170, if dark { 18 } else { 26 }),
        ),
        egui::StrokeKind::Inside,
    );
    // Винтики в углах корпуса.
    let metal = if dark {
        Color32::from_rgb(0x6e, 0x68, 0x5e)
    } else {
        Color32::from_rgb(0x8c, 0x84, 0x74)
    };
    let slot = if dark {
        Color32::from_rgb(0x1c, 0x18, 0x14)
    } else {
        Color32::from_rgb(0x39, 0x34, 0x2b)
    };
    for (fx, fy) in [(0.028, 0.085), (0.972, 0.085), (0.028, 0.915), (0.972, 0.915)] {
        let c = egui::pos2(rect.left() + w * fx, rect.top() + h * fy);
        p.circle_filled(
            egui::pos2(c.x + 1.2, c.y + 1.6),
            5.6,
            Color32::from_rgba_unmultiplied(0, 0, 0, 96),
        );
        p.circle_filled(c, 5.0, metal);
        p.circle_stroke(
            c,
            5.0,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 54)),
        );
        p.line_segment(
            [
                egui::pos2(c.x - 3.0, c.y - 1.3),
                egui::pos2(c.x + 3.0, c.y + 1.3),
            ],
            Stroke::new(1.2_f32, slot),
        );
    }
    // Затемнение для читаемости: сверху чуть, снизу плотнее, слева темнее.
    let top_a = ((if dark { 52.0 } else { 82.0 }) * dim) as u8;
    let bot_a = ((if dark { 172.0 } else { 196.0 }) * dim) as u8;
    let left_a = ((if dark { 44.0 } else { 70.0 }) * dim) as u8;
    let right_a = ((if dark { 12.0 } else { 18.0 }) * dim) as u8;
    paint_vgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(8, 10, 13, top_a),
        Color32::from_rgba_unmultiplied(8, 10, 13, bot_a),
    );
    paint_hgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(8, 10, 13, left_a),
        Color32::from_rgba_unmultiplied(8, 10, 13, right_a),
    );
}

/// «Доска»: пробковая доска в деревянной рамке с цветными кнопками-пинами.
/// `dark` — тёмная грифельная доска в тёмной раме. `dim` — сила затемнения
/// фона для читаемости (0 — без затемнения, 1 — как обычно).
fn paint_backdrop_board(p: &egui::Painter, rect: Rect, dark: bool, dim: f32) {
    let w = rect.width();
    let h = rect.height();
    let dim = dim.clamp(0.0, 1.0);
    // Деревянная рамка вокруг доски.
    let (frame_top, frame_bot) = if dark {
        (Color32::from_rgb(40, 26, 17), Color32::from_rgb(21, 13, 8))
    } else {
        (Color32::from_rgb(60, 38, 24), Color32::from_rgb(35, 21, 12))
    };
    let frame = 16.0;
    let cork = rect.shrink(frame);
    // Плавный переход материалов тоже привязан к общему затемнению фона.
    paint_vgrad(p, rect, frame_top, mix_color(frame_top, frame_bot, dim));
    // Поверхность доски: пробка — тёплый песочный градиент, тёмный
    // вариант — графитовая доска холодного сине-серого оттенка.
    let (surface_top, surface_bot) = if dark {
        (Color32::from_rgb(48, 58, 68), Color32::from_rgb(22, 28, 36))
    } else {
        (Color32::from_rgb(102, 72, 44), Color32::from_rgb(68, 47, 29))
    };
    paint_vgrad(
        p,
        cork,
        surface_top,
        mix_color(surface_top, surface_bot, dim),
    );
    // Крупные мягкие пятна/разводы.
    for i in 0..18u32 {
        let seed = i * 5 + 1;
        let pos = egui::pos2(
            cork.left() + cork.width() * hash01(seed),
            cork.top() + cork.height() * hash01(seed + 1),
        );
        let r = 16.0 + 42.0 * hash01(seed + 2);
        let col = if i % 2 == 0 {
            if dark {
                Color32::from_rgba_unmultiplied(0, 0, 0, 26)
            } else {
                Color32::from_rgba_unmultiplied(42, 26, 13, 26)
            }
        } else if dark {
            Color32::from_rgba_unmultiplied(200, 214, 228, 12)
        } else {
            Color32::from_rgba_unmultiplied(200, 154, 102, 22)
        };
        p.circle_filled(pos, r, col);
    }
    // Мелкая крошка пробки / меловая пыль: светлые и тёмные точки.
    let area = cork.width() * cork.height();
    let n = ((area / 420.0) as usize).clamp(260, 1600);
    for i in 0..n {
        let seed = i as u32 * 4 + 100_003;
        let pos = egui::pos2(
            cork.left() + cork.width() * hash01(seed),
            cork.top() + cork.height() * hash01(seed + 1),
        );
        let r = 0.7 + 2.1 * hash01(seed + 2);
        let pick = hash01(seed + 3);
        let col = if i % 2 == 0 {
            if dark {
                Color32::from_rgba_unmultiplied(0, 0, 0, (28.0 + 28.0 * pick) as u8)
            } else {
                Color32::from_rgba_unmultiplied(
                    40,
                    24,
                    12,
                    (42.0 + 58.0 * pick) as u8,
                )
            }
        } else if dark {
            Color32::from_rgba_unmultiplied(
                198,
                212,
                224,
                (8.0 + 20.0 * pick) as u8,
            )
        } else {
            Color32::from_rgba_unmultiplied(
                214,
                170,
                118,
                (26.0 + 46.0 * pick) as u8,
            )
        };
        p.circle_filled(pos, r, col);
    }
    // Тень от рамки на пробке и тонкий светлый кант рамки.
    p.rect_stroke(
        cork,
        CornerRadius::ZERO,
        Stroke::new(3.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 92)),
        egui::StrokeKind::Inside,
    );
    p.rect_stroke(
        cork.expand(1.0),
        CornerRadius::ZERO,
        Stroke::new(
            1.5_f32,
            Color32::from_rgba_unmultiplied(255, 220, 170, 34),
        ),
        egui::StrokeKind::Inside,
    );
    p.rect_stroke(
        rect.shrink(1.5),
        CornerRadius::same(8),
        Stroke::new(3.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 84)),
        egui::StrokeKind::Inside,
    );
    // Кнопки-пины, воткнутые в доску по краям.
    let pins: [(f32, f32, Color32); 6] = [
        (0.024, 0.15, Color32::from_rgb(0xd9, 0x4b, 0x45)),
        (0.976, 0.13, accent()),
        (0.024, 0.83, Color32::from_rgb(0x4a, 0x90, 0xd9)),
        (0.976, 0.85, Color32::from_rgb(0xe6, 0xb4, 0x3c)),
        (0.42, 0.035, Color32::from_rgb(0xe6, 0xb4, 0x3c)),
        (0.63, 0.04, Color32::from_rgb(0xd9, 0x4b, 0x45)),
    ];
    let pr = (w.min(h) * 0.008).clamp(5.0, 8.0);
    for (fx, fy, col) in pins {
        let c = egui::pos2(rect.left() + w * fx, rect.top() + h * fy);
        p.circle_filled(
            egui::pos2(c.x + pr * 0.45, c.y + pr * 0.6),
            pr * 1.05,
            Color32::from_rgba_unmultiplied(0, 0, 0, 96),
        );
        p.circle_filled(c, pr, col);
        p.circle_stroke(
            c,
            pr,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 72)),
        );
        p.circle_filled(
            egui::pos2(c.x - pr * 0.32, c.y - pr * 0.34),
            pr * 0.32,
            Color32::from_rgba_unmultiplied(255, 255, 255, 150),
        );
    }
    // Затемнение для читаемости текста и управления (с учётом ползунка).
    let veil = (if dark { 26.0 } else { 34.0 } * dim) as u8;
    p.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(8, 10, 13, veil));
    let top_a = ((if dark { 44.0 } else { 62.0 }) * dim) as u8;
    let bot_a = ((if dark { 176.0 } else { 196.0 }) * dim) as u8;
    paint_vgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(8, 10, 13, top_a),
        Color32::from_rgba_unmultiplied(8, 10, 13, bot_a),
    );
}

/// «Море»: ночное небо, луна с дорожкой на воде и бегущие волны.
/// `dim` — сила затемнения фона (0 — без затемнения, 1 — как обычно).
fn paint_backdrop_sea(p: &egui::Painter, rect: Rect, time: f32, dim: f32) {
    let w = rect.width();
    let h = rect.height();
    let horizon = rect.top() + h * 0.44;
    let sky = Rect::from_min_max(rect.min, egui::pos2(rect.right(), horizon));
    let sea_bottom = rect.bottom();
    // Небо: глубокая синева сверху к светлеющей полосе у горизонта.
    paint_vgrad(
        p,
        sky,
        Color32::from_rgb(7, 15, 33),
        Color32::from_rgb(32, 60, 90),
    );
    // Море: от светлого у горизонта к почти чёрному внизу.
    let sea = Rect::from_min_max(
        egui::pos2(rect.left(), horizon),
        egui::pos2(rect.right(), sea_bottom),
    );
    paint_vgrad(
        p,
        sea,
        Color32::from_rgb(22, 56, 86),
        Color32::from_rgb(5, 13, 27),
    );
    // Звёзды в небе (детерминированные, выше горизонта).
    for i in 0..46u32 {
        let seed = i * 7 + 17;
        let x = rect.left() + w * hash01(seed);
        let y = rect.top() + (horizon - rect.top()) * 0.9 * hash01(seed + 1);
        let r = 0.6 + 0.9 * hash01(seed + 2);
        let a = (42.0 + 96.0 * hash01(seed + 3)) as u8;
        p.circle_filled(
            egui::pos2(x, y),
            r,
            Color32::from_rgba_unmultiplied(226, 236, 250, a),
        );
    }
    // Луна над горизонтом (над кругом спектра, левее текстовой колонки).
    let moon = egui::pos2(rect.left() + w * 0.50, rect.top() + h * 0.10);
    let mr = (h * 0.026).clamp(10.0, 20.0);
    paint_radial_glow(
        p,
        moon,
        h * 0.34,
        Color32::from_rgba_unmultiplied(186, 212, 240, 46),
        Color32::from_rgba_unmultiplied(186, 212, 240, 0),
    );
    p.circle_filled(
        moon,
        mr,
        Color32::from_rgba_unmultiplied(236, 239, 226, 200),
    );
    p.circle_filled(
        egui::pos2(moon.x - mr * 0.35, moon.y - mr * 0.30),
        mr * 0.55,
        Color32::from_rgba_unmultiplied(250, 250, 242, 90),
    );
    // Мягкое свечение у горизонта и тонкая линия.
    paint_radial_glow(
        p,
        egui::pos2(rect.left() + w * 0.5, horizon),
        w * 0.55,
        Color32::from_rgba_unmultiplied(118, 168, 208, 38),
        Color32::from_rgba_unmultiplied(118, 168, 208, 0),
    );
    p.line_segment(
        [
            egui::pos2(rect.left(), horizon),
            egui::pos2(rect.right(), horizon),
        ],
        Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(176, 208, 232, 58)),
    );
    // Лунная дорожка: светлые штрихи на воде под луной.
    for i in 0..14u32 {
        let t = (i as f32 + 0.5) / 14.0;
        let y = horizon + (sea_bottom - horizon) * 0.92 * t.powf(1.35) + 4.0;
        let half = w * (0.012 + 0.030 * t);
        let cx = moon.x + (hash01(i * 11 + 3) - 0.5) * w * 0.024 * t;
        let a = (68.0 * (1.0 - t * 0.66)) as u8;
        let col = Color32::from_rgba_unmultiplied(214, 228, 244, a);
        p.line_segment(
            [egui::pos2(cx - half, y), egui::pos2(cx + half, y)],
            Stroke::new(1.6 + 2.2 * t, col),
        );
    }
    // Волны: слои синусоид — у горизонта мельче и гуще, внизу крупнее;
    // фаза медленно бежит со временем.
    let layers = 16usize;
    let steps = 48usize;
    for i in 0..layers {
        let t = i as f32 / (layers - 1) as f32;
        let y0 = horizon + (sea_bottom - horizon) * (0.03 + 0.92 * t.powf(1.45));
        let amp = 1.2 + 7.0 * t;
        let freq = 0.006 + 0.006 * hash01(i as u32 * 3 + 1) + 0.004 * t;
        let speed = 0.25 + 0.55 * hash01(i as u32 * 5 + 2) + 0.35 * t;
        let dir = if i % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
        let phase = hash01(i as u32 * 7 + 4) * std::f32::consts::TAU + time * speed * dir;
        let col = Color32::from_rgba_unmultiplied(148, 194, 226, (22.0 + 46.0 * t) as u8);
        let mut pts = Vec::with_capacity(steps + 1);
        for s in 0..=steps {
            let x = rect.left() + w * s as f32 / steps as f32;
            let y = y0
                + (x * freq + phase).sin() * amp
                + (x * freq * 2.1 - phase * 0.7).sin() * amp * 0.35;
            pts.push(egui::pos2(x, y));
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.0 + 2.0 * t, col)));
    }
    // Затемнение для читаемости: сверху чуть, снизу плотнее.
    let dim = dim.clamp(0.0, 1.0);
    paint_vgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(6, 10, 18, (56.0 * dim) as u8),
        Color32::from_rgba_unmultiplied(4, 8, 16, (186.0 * dim) as u8),
    );
    paint_hgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(6, 10, 18, (56.0 * dim) as u8),
        Color32::from_rgba_unmultiplied(6, 10, 18, (26.0 * dim) as u8),
    );
}

/// «Море (закат)»: тёплое небо, солнце у горизонта, дорожка на воде
/// и бегущие волны. `dim` — сила затемнения фона (0..=1).
fn paint_backdrop_sea_sunset(p: &egui::Painter, rect: Rect, time: f32, dim: f32) {
    let w = rect.width();
    let h = rect.height();
    let dim = dim.clamp(0.0, 1.0);
    let horizon = rect.top() + h * 0.42;
    let sky = Rect::from_min_max(rect.min, egui::pos2(rect.right(), horizon));
    let sea_bottom = rect.bottom();
    let sun = egui::pos2(rect.left() + w * 0.52, horizon - h * 0.004);
    let sr = (h * 0.036).clamp(14.0, 26.0);
    // Небо на закате: тёмно-фиолетовое сверху к тёплому у горизонта.
    paint_vgrad(
        p,
        sky,
        Color32::from_rgb(26, 18, 54),
        Color32::from_rgb(176, 84, 72),
    );
    // Море: тёплый отблеск у горизонта, глубокий синий внизу.
    let sea = Rect::from_min_max(
        egui::pos2(rect.left(), horizon),
        egui::pos2(rect.right(), sea_bottom),
    );
    paint_vgrad(
        p,
        sea,
        Color32::from_rgb(152, 82, 78),
        Color32::from_rgb(12, 14, 34),
    );
    // Вечерние облака-полосы в небе.
    for i in 0..5u32 {
        let seed = i * 9 + 31;
        let y = rect.top() + (horizon - rect.top()) * (0.22 + 0.14 * i as f32);
        let xc = rect.left() + w * hash01(seed);
        let half = w * (0.06 + 0.10 * hash01(seed + 1));
        let a = (26.0 + 26.0 * hash01(seed + 2)) as u8;
        p.line_segment(
            [egui::pos2(xc - half, y), egui::pos2(xc + half, y)],
            Stroke::new(
                (3.0 + 5.0 * hash01(seed + 3)) as f32,
                Color32::from_rgba_unmultiplied(48, 26, 54, a),
            ),
        );
    }
    // Тёплое зарево вокруг солнца (и над водой).
    paint_radial_glow(
        p,
        sun,
        h * 0.50,
        Color32::from_rgba_unmultiplied(255, 168, 96, 86),
        Color32::from_rgba_unmultiplied(255, 168, 96, 0),
    );
    paint_radial_glow(
        p,
        sun,
        h * 0.19,
        Color32::from_rgba_unmultiplied(255, 214, 150, 120),
        Color32::from_rgba_unmultiplied(255, 214, 150, 0),
    );
    // Солнце, наполовину ушедшее за горизонт.
    p.circle_filled(
        sun,
        sr,
        Color32::from_rgba_unmultiplied(255, 226, 172, 235),
    );
    // Дорожка от солнца на воде.
    for i in 0..14u32 {
        let t = (i as f32 + 0.5) / 14.0;
        let y = horizon + (sea_bottom - horizon) * 0.92 * t.powf(1.35) + 3.0;
        let half = w * (0.012 + 0.034 * t);
        let cx = sun.x + (hash01(i * 11 + 5) - 0.5) * w * 0.022 * t;
        let a = (124.0 * (1.0 - t * 0.62)) as u8;
        p.line_segment(
            [egui::pos2(cx - half, y), egui::pos2(cx + half, y)],
            Stroke::new(
                1.6 + 2.2 * t,
                Color32::from_rgba_unmultiplied(255, 198, 134, a),
            ),
        );
    }
    // Волны: сверху тёплые блики заката, ниже — холодный синий.
    let layers = 16usize;
    let steps = 48usize;
    for i in 0..layers {
        let t = i as f32 / (layers - 1) as f32;
        let y0 = horizon + (sea_bottom - horizon) * (0.03 + 0.92 * t.powf(1.45));
        let amp = 1.2 + 7.0 * t;
        let freq = 0.006 + 0.006 * hash01(i as u32 * 3 + 1) + 0.004 * t;
        let speed = 0.25 + 0.55 * hash01(i as u32 * 5 + 2) + 0.35 * t;
        let dir = if i % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
        let phase = hash01(i as u32 * 7 + 4) * std::f32::consts::TAU + time * speed * dir;
        let warm = Color32::from_rgb(255, 172, 120);
        let cool = Color32::from_rgb(112, 142, 188);
        let base = mix_color(warm, cool, t);
        let col = Color32::from_rgba_unmultiplied(
            base.r(),
            base.g(),
            base.b(),
            (30.0 + 40.0 * t) as u8,
        );
        let mut pts = Vec::with_capacity(steps + 1);
        for s in 0..=steps {
            let x = rect.left() + w * s as f32 / steps as f32;
            let y = y0
                + (x * freq + phase).sin() * amp
                + (x * freq * 2.1 - phase * 0.7).sin() * amp * 0.35;
            pts.push(egui::pos2(x, y));
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.0 + 2.0 * t, col)));
    }
    // Затемнение для читаемости (с учётом ползунка).
    paint_vgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(12, 8, 22, (44.0 * dim) as u8),
        Color32::from_rgba_unmultiplied(6, 8, 18, (176.0 * dim) as u8),
    );
    paint_hgrad(
        p,
        rect,
        Color32::from_rgba_unmultiplied(12, 8, 22, (46.0 * dim) as u8),
        Color32::from_rgba_unmultiplied(12, 8, 22, (20.0 * dim) as u8),
    );
}

#[derive(Clone, Copy)]
enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    /// Список-очередь: три строки.
    Queue,
    /// Текст песни: «Aa».
    Lyrics,
    /// Мини-плеер: маленькое окошко.
    Mini,
    /// Выбор устройства: монитор и телефон.
    Device,
    /// Звоночек: колокол.
    Bell,
    /// Динамик: 0 — выключен, 1 — тихо, 2 — громко.
    Volume(u8),
}

/// Иконка GitHub — настоящий силуэт Octocat из `assets/github.png`,
/// вшит в exe, чтобы не зависеть от файлов рядом.
const GITHUB_ICON: &[u8] = include_bytes!("../assets/github.png");

/// Псевдослучайное число 0..1 из индекса — стабильный «силуэт» эквалайзера.
fn hash01(i: u32) -> f32 {
    let mut x = i.wrapping_mul(2654435761);
    x ^= x >> 15;
    x = x.wrapping_mul(2246822519);
    x ^= x >> 13;
    (x & 0xffff) as f32 / 65535.0
}

/// Круглая кнопка микрофона в чате с DJ. При записи — акцент с квадратом
/// «стоп» и пульсацией от громкости, при распознавании — дуга загрузки.
fn dj_mic_btn(
    ui: &mut egui::Ui,
    size: f32,
    recording: bool,
    busy: bool,
    level: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let c = rect.center();
    let r = size * 0.5;
    if recording {
        let lv = (level * 7.0).clamp(0.0, 1.0);
        p.circle_stroke(c, r + 1.5 + lv * 3.5, Stroke::new(1.5_f32, accent_alpha(120)));
        p.circle_filled(c, r, accent());
    } else if busy {
        p.circle_filled(c, r, card());
        p.circle_stroke(c, r, Stroke::new(1.0_f32, accent_alpha(170)));
    } else {
        p.circle_filled(c, r, if resp.hovered() { card_hover() } else { card() });
        p.circle_stroke(
            c,
            r,
            Stroke::new(
                1.0_f32,
                if resp.hovered() { accent() } else { stroke_col() },
            ),
        );
    }
    let col = if recording {
        on_accent()
    } else if busy || resp.hovered() {
        accent()
    } else {
        txt()
    };
    if recording {
        let s = size * 0.22;
        p.rect_filled(
            Rect::from_center_size(c, Vec2::splat(s)),
            CornerRadius::same(2),
            col,
        );
    } else if busy {
        let rr = size * 0.19;
        let t = (ui.input(|i| i.time) as f32) * 5.0;
        let pts: Vec<egui::Pos2> = (0..=22)
            .map(|i| {
                let a = t + i as f32 / 22.0 * std::f32::consts::TAU * 0.78;
                egui::pos2(c.x + a.cos() * rr, c.y + a.sin() * rr)
            })
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, col)));
    } else {
        // Микрофон: капсула, дужка и ножка.
        let w = Stroke::new(1.7_f32, col);
        let cap = Rect::from_center_size(
            egui::pos2(c.x, c.y - size * 0.05),
            Vec2::new(size * 0.20, size * 0.34),
        );
        p.rect_filled(cap, CornerRadius::same((size * 0.10) as u8), col);
        let r2 = size * 0.23;
        let arc: Vec<egui::Pos2> = (0..=16)
            .map(|i| {
                let a = std::f32::consts::PI * (0.06 + 0.88 * i as f32 / 16.0);
                egui::pos2(
                    c.x - a.cos() * r2,
                    c.y + size * 0.02 + a.sin() * r2 * 0.72,
                )
            })
            .collect();
        p.add(egui::Shape::line(arc, w));
        p.line_segment(
            [
                egui::pos2(c.x, c.y + size * 0.02 + r2 * 0.72),
                egui::pos2(c.x, c.y + size * 0.31),
            ],
            w,
        );
        p.line_segment(
            [
                egui::pos2(c.x - size * 0.13, c.y + size * 0.31),
                egui::pos2(c.x + size * 0.13, c.y + size * 0.31),
            ],
            w,
        );
    }
    resp
}

/// Круглая кнопка отправки сообщения в чате с DJ (стрелка вправо).
fn dj_send_btn(ui: &mut egui::Ui, size: f32, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_cursor(if enabled {
        egui::CursorIcon::PointingHand
    } else {
        egui::CursorIcon::Default
    });
    let p = ui.painter();
    let c = rect.center();
    let r = size * 0.5;
    let fill = if !enabled {
        card()
    } else if resp.hovered() {
        accent_light()
    } else {
        accent()
    };
    p.circle_filled(c, r, fill);
    if !enabled {
        p.circle_stroke(c, r, Stroke::new(1.0_f32, stroke_col()));
    }
    let col = if enabled { on_accent() } else { muted() };
    let w = Stroke::new(2.0_f32, col);
    p.line_segment(
        [egui::pos2(c.x - 6.0, c.y), egui::pos2(c.x + 6.0, c.y)],
        w,
    );
    p.line_segment(
        [
            egui::pos2(c.x + 1.5, c.y - 4.5),
            egui::pos2(c.x + 6.0, c.y),
        ],
        w,
    );
    p.line_segment(
        [
            egui::pos2(c.x + 1.5, c.y + 4.5),
            egui::pos2(c.x + 6.0, c.y),
        ],
        w,
    );
    resp
}

fn icon_btn(ui: &mut egui::Ui, size: f32, icon: Icon) -> egui::Response {
    icon_btn_state(ui, size, icon, false)
}

/// Кнопка-иконка GitHub: картинка из `assets/github.png`, подсвечивается
/// как остальные иконки (без рамки и фона).
fn github_btn(ui: &mut egui::Ui, size: f32, tex: &egui::TextureHandle) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let col = if resp.hovered() { txt() } else { muted() };
        let side = size * 0.82;
        let img = egui::Image::new((tex.id(), Vec2::splat(side))).tint(col);
        img.paint_at(ui, Rect::from_center_size(rect.center(), Vec2::splat(side)));
    }
    resp
}

fn icon_btn_state(
    ui: &mut egui::Ui,
    size: f32,
    icon: Icon,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let p = ui.painter();
    let c = rect.center();
    let dark = on_accent();
    match icon {
        Icon::Play => {
            let col = if resp.hovered() { accent_light() } else { accent() };
            p.circle_filled(c, size * 0.5, col);
            let r = size * 0.19;
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - r * 0.55, c.y - r),
                    egui::pos2(c.x - r * 0.55, c.y + r),
                    egui::pos2(c.x + r * 0.95, c.y),
                ],
                dark,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            let col = if resp.hovered() { accent_light() } else { accent() };
            p.circle_filled(c, size * 0.5, col);
            let bw = size * 0.11;
            let bh = size * 0.32;
            p.rect_filled(
                Rect::from_center_size(egui::pos2(c.x - bw * 1.2, c.y), Vec2::new(bw, bh)),
                CornerRadius::same(1),
                dark,
            );
            p.rect_filled(
                Rect::from_center_size(egui::pos2(c.x + bw * 1.2, c.y), Vec2::new(bw, bh)),
                CornerRadius::same(1),
                dark,
            );
        }
        Icon::Shuffle => {
            let col = if active {
                accent()
            } else if resp.hovered() {
                txt()
            } else {
                muted()
            };
            let r = size * 0.24;
            let w = Stroke::new(1.8_f32, col);
            p.line_segment(
                [
                    egui::pos2(c.x - r, c.y - r * 0.75),
                    egui::pos2(c.x + r, c.y + r * 0.75),
                ],
                w,
            );
            p.line_segment(
                [
                    egui::pos2(c.x - r, c.y + r * 0.75),
                    egui::pos2(c.x + r, c.y - r * 0.75),
                ],
                w,
            );
            let t = size * 0.09;
            for yy in [c.y - r * 0.75, c.y + r * 0.75] {
                p.add(egui::Shape::convex_polygon(
                    vec![
                        egui::pos2(c.x + r + t, yy),
                        egui::pos2(c.x + r - t * 0.4, yy - t),
                        egui::pos2(c.x + r - t * 0.4, yy + t),
                    ],
                    col,
                    Stroke::NONE,
                ));
            }
        }
        Icon::Queue => {
            let col = if active {
                accent()
            } else if resp.hovered() {
                txt()
            } else {
                muted()
            };
            let r = size * 0.30;
            let w = Stroke::new(1.7_f32, col);
            for (i, y) in [c.y - r * 0.78, c.y, c.y + r * 0.78].iter().enumerate() {
                let len = if i == 2 { r * 1.15 } else { r * 2.0 };
                p.line_segment(
                    [egui::pos2(c.x - r, *y), egui::pos2(c.x - r + len, *y)],
                    w,
                );
            }
        }
        Icon::Lyrics => {
            let col = if active {
                accent()
            } else if resp.hovered() {
                txt()
            } else {
                muted()
            };
            p.text(
                c,
                Align2::CENTER_CENTER,
                "Aa",
                FontId::proportional(size * 0.52),
                col,
            );
        }
        Icon::Mini => {
            let col = if active {
                accent()
            } else if resp.hovered() {
                txt()
            } else {
                muted()
            };
            let w = Stroke::new(1.4_f32, col);
            let outer = Rect::from_center_size(c, Vec2::new(size * 0.64, size * 0.50));
            p.rect_stroke(outer, CornerRadius::same(3), w, egui::StrokeKind::Inside);
            let bar = Rect::from_min_max(
                egui::pos2(outer.left() + 3.0, outer.bottom() - size * 0.16),
                egui::pos2(outer.right() - 3.0, outer.bottom() - 3.0),
            );
            p.rect_filled(bar, CornerRadius::same(1), col);
        }
        Icon::Device => {
            let col = if active {
                accent()
            } else if resp.hovered() {
                txt()
            } else {
                muted()
            };
            let w = Stroke::new(1.5_f32, col);
            // монитор
            let scr = Rect::from_center_size(
                egui::pos2(c.x - size * 0.09, c.y - size * 0.05),
                Vec2::new(size * 0.46, size * 0.32),
            );
            p.rect_stroke(
                scr,
                CornerRadius::same(3),
                w,
                egui::StrokeKind::Inside,
            );
            p.line_segment(
                [
                    egui::pos2(scr.center().x, scr.bottom()),
                    egui::pos2(scr.center().x, scr.bottom() + size * 0.10),
                ],
                w,
            );
            p.line_segment(
                [
                    egui::pos2(scr.center().x - size * 0.10, scr.bottom() + size * 0.10),
                    egui::pos2(scr.center().x + size * 0.10, scr.bottom() + size * 0.10),
                ],
                w,
            );
            // телефон
            let ph = Rect::from_center_size(
                egui::pos2(c.x + size * 0.30, c.y + size * 0.13),
                Vec2::new(size * 0.20, size * 0.38),
            );
            p.rect_stroke(
                ph,
                CornerRadius::same(3),
                w,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Bell => {
            let col = if active {
                accent()
            } else if resp.hovered() {
                txt()
            } else {
                muted()
            };
            // Узкий колокол: купол-дуга, плавно расширяющийся к ободку,
            // сам ободок и маленький язычок.
            let dome_y = c.y - size * 0.17;
            let r = size * 0.135;
            let rim_y = c.y + size * 0.21;
            let bw = size * 0.245;
            let mut pts = Vec::with_capacity(16);
            for k in 0..=12 {
                let a = std::f32::consts::PI + std::f32::consts::PI * (k as f32 / 12.0);
                pts.push(egui::pos2(c.x + r * a.cos(), dome_y + r * a.sin()));
            }
            pts.push(egui::pos2(c.x + bw, rim_y));
            pts.push(egui::pos2(c.x - bw, rim_y));
            p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
            // Ободок чуть шире корпуса — колокол не выглядит конусом.
            p.rect_filled(
                Rect::from_center_size(
                    egui::pos2(c.x, rim_y),
                    Vec2::new(size * 0.56, size * 0.07),
                ),
                CornerRadius::same(1),
                col,
            );
            // Язычок.
            p.circle_filled(egui::pos2(c.x, rim_y + size * 0.115), size * 0.06, col);
        }
        Icon::Volume(level) => {
            let col = if resp.hovered() { txt() } else { muted() };
            let bx = c.x - size * 0.34;
            // корпус динамика
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(bx, c.y - size * 0.12),
                    egui::pos2(bx + size * 0.14, c.y - size * 0.12),
                    egui::pos2(bx + size * 0.34, c.y - size * 0.32),
                    egui::pos2(bx + size * 0.34, c.y + size * 0.32),
                    egui::pos2(bx + size * 0.14, c.y + size * 0.12),
                    egui::pos2(bx, c.y + size * 0.12),
                ],
                col,
                Stroke::NONE,
            ));
            // звуковые дуги
            let arc = |r: f32| {
                let mut pts = Vec::new();
                for k in 0..=12 {
                    let a = -0.95 + 1.9 * (k as f32 / 12.0);
                    pts.push(egui::pos2(
                        bx + size * 0.36 + r * a.cos(),
                        c.y + r * a.sin(),
                    ));
                }
                pts
            };
            if level >= 1 {
                p.add(egui::Shape::line(
                    arc(size * 0.22),
                    Stroke::new(1.3_f32, col),
                ));
            }
            if level >= 2 {
                p.add(egui::Shape::line(
                    arc(size * 0.38),
                    Stroke::new(1.3_f32, col),
                ));
            }
            if level == 0 {
                let m = size * 0.09;
                let x0 = c.x + size * 0.26;
                p.line_segment(
                    [
                        egui::pos2(x0 - m, c.y - m),
                        egui::pos2(x0 + m, c.y + m),
                    ],
                    Stroke::new(1.4_f32, col),
                );
                p.line_segment(
                    [
                        egui::pos2(x0 - m, c.y + m),
                        egui::pos2(x0 + m, c.y - m),
                    ],
                    Stroke::new(1.4_f32, col),
                );
            }
        }
        Icon::Prev | Icon::Next => {
            let col = if resp.hovered() { txt() } else { muted() };
            let r = size * 0.22;
            let dir = if matches!(icon, Icon::Next) { -1.0 } else { 1.0 };
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x + r * 1.1 * dir, c.y - r),
                    egui::pos2(c.x + r * 1.1 * dir, c.y + r),
                    egui::pos2(c.x - r * 0.5 * dir, c.y),
                ],
                col,
                Stroke::NONE,
            ));
            p.rect_filled(
                Rect::from_min_size(
                    if dir > 0.0 {
                        egui::pos2(c.x + r * 1.15, c.y - r)
                    } else {
                        egui::pos2(c.x - r * 1.45, c.y - r)
                    },
                    Vec2::new(size * 0.09, r * 2.0),
                ),
                CornerRadius::same(1),
                col,
            );
        }
    }
    resp
}

/// Кнопка-сердечко: серая, пока трек не в любимых, зелёная — когда в любимых.
fn like_btn(ui: &mut egui::Ui, size: f32, liked: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let col = if liked {
        if resp.hovered() {
            accent_light()
        } else {
            accent()
        }
    } else if resp.hovered() {
        txt()
    } else {
        muted()
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "♥",
        FontId::proportional(size * 0.8),
        col,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if liked {
            "Убрать из любимых"
        } else {
            "В любимые"
        })
}

/// Регулятор громкости в стиле Spotify: тонкая полоса, заливка, кружок-ползунок.
/// Возвращает true, если значение изменилось (клик или протяжка).
fn volume_slider(ui: &mut egui::Ui, vol: &mut u8) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(104.0, 24.0), Sense::click_and_drag());
    let hovered = resp.hovered() || resp.dragged();
    let p = ui.painter();
    let cy = rect.center().y;
    let bar = Rect::from_min_max(
        egui::pos2(rect.left(), cy - 2.5),
        egui::pos2(rect.right(), cy + 2.5),
    );
    p.rect_filled(bar, CornerRadius::same(2), stroke_col());
    let frac = (*vol as f32 / 100.0).clamp(0.0, 1.0);
    let hx = rect.left() + rect.width() * frac;
    if frac > 0.0 {
        let filled = Rect::from_min_max(
            bar.min,
            egui::pos2(hx.max(bar.left() + 2.0), bar.max.y),
        );
        p.rect_filled(
            filled,
            CornerRadius::same(2),
            if hovered {
                accent()
            } else {
                accent_dim()
            },
        );
    }
    p.circle_filled(
        egui::pos2(hx, cy),
        if hovered { 5.5 } else { 4.0 },
        txt(),
    );
    let mut changed = false;
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let nv =
                (((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * 100.0).round() as u8;
            if nv != *vol {
                *vol = nv;
                changed = true;
            }
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    changed
}

fn uv_full() -> Rect {
    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
}

fn fmt_time(ms: u32) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// `YYYY-MM-DD` → `ДД.ММ.ГГГГ`, `YYYY-MM` → `ММ.ГГГГ`.
fn fmt_release_date(s: &str) -> Option<String> {
    let b = s.trim().as_bytes();
    if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
        let y = std::str::from_utf8(&b[0..4]).ok()?;
        let m = std::str::from_utf8(&b[5..7]).ok()?;
        let d = std::str::from_utf8(&b[8..10]).ok()?;
        if y.bytes().all(|c| c.is_ascii_digit())
            && m.bytes().all(|c| c.is_ascii_digit())
            && d.bytes().all(|c| c.is_ascii_digit())
        {
            return Some(format!("{d}.{m}.{y}"));
        }
    }
    if b.len() == 7 && b[4] == b'-' {
        let y = std::str::from_utf8(&b[0..4]).ok()?;
        let m = std::str::from_utf8(&b[5..7]).ok()?;
        if y.bytes().all(|c| c.is_ascii_digit()) && m.bytes().all(|c| c.is_ascii_digit()) {
            return Some(format!("{m}.{y}"));
        }
    }
    None
}

/// 1234567 → «1 234 567».
fn fmt_count(n: u64) -> String {
    let raw = n.to_string();
    let mut out = String::new();
    for (i, ch) in raw.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

// ---------- часы ----------
#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    dow: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut WinSystemTime);
}

fn local_time() -> WinSystemTime {
    let mut t = WinSystemTime {
        year: 0,
        month: 0,
        dow: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        ms: 0,
    };
    unsafe { GetLocalTime(&mut t) };
    t
}

fn weekday_ru(dow: u16) -> &'static str {
    match dow {
        0 => "вс",
        1 => "пн",
        2 => "вт",
        3 => "ср",
        4 => "чт",
        5 => "пт",
        _ => "сб",
    }
}

fn month_ru(m: u16) -> &'static str {
    match m {
        1 => "января",
        2 => "февраля",
        3 => "марта",
        4 => "апреля",
        5 => "мая",
        6 => "июня",
        7 => "июля",
        8 => "августа",
        9 => "сентября",
        10 => "октября",
        11 => "ноября",
        _ => "декабря",
    }
}

/// Рисует часы (время и дату) в прямоугольнике `rect`.
/// `halign` — выравнивание по горизонтали; `inline` — дата в одну строку
/// с временем (слева направо), иначе под временем.
fn paint_clock(
    p: &egui::Painter,
    rect: Rect,
    halign: egui::Align,
    time_size: f32,
    date_size: f32,
    inline: bool,
    with_date: bool,
) {
    let t = local_time();
    let time = format!("{:02}:{:02}", t.hour, t.minute);
    let date = format!("{}, {} {}", weekday_ru(t.dow), t.day, month_ru(t.month));
    let (x, anchor) = match halign {
        egui::Align::Min => (rect.left(), Align2::LEFT_TOP),
        egui::Align::Center => (rect.center().x, Align2::CENTER_TOP),
        egui::Align::Max => (rect.right(), Align2::RIGHT_TOP),
    };
    let row_h = time_size * 1.18;
    let stacked = !inline && with_date;
    let total_h = if stacked {
        row_h + date_size * 1.25 + 1.0
    } else {
        row_h
    };
    let top = rect.center().y - total_h * 0.5;
    if inline {
        let r = p.text(
            egui::pos2(rect.left(), top),
            Align2::LEFT_TOP,
            time,
            FontId::proportional(time_size),
            txt(),
        );
        if with_date {
            p.text(
                egui::pos2(r.right() + 8.0, top + (row_h - date_size * 1.2).max(0.0) * 0.5),
                Align2::LEFT_TOP,
                date,
                FontId::proportional(date_size),
                muted(),
            );
        }
    } else {
        let r = p.text(
            egui::pos2(x, top),
            anchor,
            time,
            FontId::proportional(time_size),
            txt(),
        );
        if with_date {
            p.text(
                egui::pos2(x, r.bottom() + 1.0),
                anchor,
                date,
                FontId::proportional(date_size),
                muted(),
            );
        }
    }
}

/// «1 слушатель», «12 слушателей», «1 234 слушателя».
fn listeners_text(n: u64) -> String {
    let last2 = n % 100;
    let last = n % 10;
    let word = if (11..=14).contains(&last2) {
        "слушателей"
    } else if last == 1 {
        "слушатель"
    } else if (2..=4).contains(&last) {
        "слушателя"
    } else {
        "слушателей"
    };
    format!("{} {word}", fmt_count(n))
}

// ---------- знак spotylite: перо лежит на полке ----------

/// Перо: основание и остриё в единичном круге (радиус 1, центр в нуле).
const FEATHER_BASE: egui::Vec2 = egui::Vec2::new(-0.44, 0.24);
const FEATHER_TIP: egui::Vec2 = egui::Vec2::new(0.66, -0.50);
/// Ширина опахала по обе стороны от стержня — широкое, как у пера Lithium.
const FEATHER_W_UP: f32 = 0.80;
const FEATHER_W_DOWN: f32 = 0.62;
/// Голый стержень за основанием и его толщина.
const FEATHER_STEM: f32 = 0.30;
const FEATHER_STEM_W: f32 = 0.065;
/// Светлый стержень внутри опахала.
const FEATHER_QUILL_W: f32 = 0.075;
/// Цвет опахала — светлый, как у значка Lithium.
const FEATHER_COL: egui::Color32 = egui::Color32::from_rgb(0xf1, 0xfb, 0xf4);

/// Направление пера и перпендикуляр к нему.
fn feather_frame() -> (egui::Vec2, egui::Vec2) {
    let u = (FEATHER_TIP - FEATHER_BASE).normalized();
    (u, egui::Vec2::new(-u.y, u.x))
}

/// Контур опахала: широкая выпуклая форма с острым кончиком.
fn feather_outline() -> Vec<egui::Vec2> {
    let (_, v) = feather_frame();
    let mid = (FEATHER_BASE + FEATHER_TIP) * 0.5;
    let ctrl_up = mid - v * FEATHER_W_UP;
    let ctrl_dn = mid + v * FEATHER_W_DOWN;
    let n = 30;
    let mut pts = Vec::with_capacity(2 * n + 2);
    // верхняя кромка — до самого острия
    for i in 0..=n {
        let t = i as f32 / n as f32;
        pts.push(quad_point(FEATHER_BASE, ctrl_up, FEATHER_TIP, t));
    }
    // нижняя кромка — обратно к основанию
    for i in 1..=n {
        let t = i as f32 / n as f32;
        pts.push(quad_point(FEATHER_TIP, ctrl_dn, FEATHER_BASE, t));
    }
    pts
}

/// Рваные вырезы на нижней кромке — «перья» как у значка Lithium.
fn feather_notches() -> Vec<(egui::Vec2, f32)> {
    let (_, v) = feather_frame();
    let mid = (FEATHER_BASE + FEATHER_TIP) * 0.5;
    let ctrl_dn = mid + v * FEATHER_W_DOWN;
    let mut out = Vec::new();
    for (t, rr) in [(0.15f32, 0.135f32), (0.33, 0.120), (0.51, 0.100)] {
        let edge = quad_point(FEATHER_TIP, ctrl_dn, FEATHER_BASE, t);
        out.push((edge, rr));
    }
    out
}

/// Стержень пера (выступает за опахало к полке).
fn feather_stem() -> (egui::Vec2, egui::Vec2, f32) {
    let (u, _) = feather_frame();
    let len = (FEATHER_TIP - FEATHER_BASE).length();
    (
        FEATHER_BASE - u * FEATHER_STEM,
        FEATHER_BASE + u * (0.20 * len),
        FEATHER_STEM_W,
    )
}

/// Светлый стержень внутри опахала: от основания почти до острия.
fn feather_quill() -> (egui::Vec2, egui::Vec2, f32) {
    let (u, _) = feather_frame();
    let len = (FEATHER_TIP - FEATHER_BASE).length();
    (
        FEATHER_BASE + u * (0.11 * len),
        FEATHER_TIP - u * (0.24 * len),
        FEATHER_QUILL_W,
    )
}

fn quad_point(p0: egui::Vec2, p1: egui::Vec2, p2: egui::Vec2, t: f32) -> egui::Vec2 {
    let mt = 1.0 - t;
    p0 * (mt * mt) + p1 * (2.0 * mt * t) + p2 * (t * t)
}

fn point_in_poly(poly: &[egui::Vec2], p: egui::Vec2) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[j];
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if p.x < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn dist_to_segment(p: egui::Vec2, a: egui::Vec2, b: egui::Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Знак в интерфейсе: зелёный круг и лежащее в нём светлое перо.
fn paint_brand(painter: &egui::Painter, rect: egui::Rect, hot: bool) {
    let r = rect.width().min(rect.height()) * 0.5;
    let c = rect.center();
    let green = if hot {
        accent_light()
    } else {
        accent()
    };
    let feather = FEATHER_COL;
    painter.circle_filled(c, r, green);

    // стержень пера
    let (s0, s1, sw) = feather_stem();
    let sw = (sw * r).max(0.9);
    let p0 = c + s0 * r;
    let p1 = c + s1 * r;
    painter.line_segment([p0, p1], egui::Stroke::new(sw, feather));
    painter.circle_filled(p0, sw * 0.5, feather);

    let outline: Vec<egui::Pos2> = feather_outline().iter().map(|v| c + *v * r).collect();
    painter.add(egui::Shape::convex_polygon(
        outline,
        feather,
        egui::Stroke::NONE,
    ));

    // вырезы-бородки и стержень — зелёным по светлому опахалу
    for (npos, nr) in feather_notches() {
        painter.circle_filled(c + npos * r, (nr * r).max(0.9), green);
    }
    let (q0, q1, qw) = feather_quill();
    let qw = (qw * r).max(1.0);
    let qa = c + q0 * r;
    let qb = c + q1 * r;
    painter.line_segment([qa, qb], egui::Stroke::new(qw, green));
    painter.circle_filled(qa, qw * 0.5, green);
    painter.circle_filled(qb, qw * 0.5, green);
}

/// Иконка окна: тот же знак, отрисованный в RGBA (без сглаживания из egui).
fn brand_icon(size: u32) -> egui::IconData {
    let outline = feather_outline();
    let (s0, s1, sw) = feather_stem();
    let (q0, q1, qw) = feather_quill();
    let notches = feather_notches();
    let n = 4usize;
    let total = (n * n) as f32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut cov = 0.0f32;
            let mut sum = [0.0f32; 3];
            for sy in 0..n {
                for sx in 0..n {
                    let fx = (x as f32 + (sx as f32 + 0.5) / n as f32) / size as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) / n as f32) / size as f32;
                    let p = egui::vec2(fx * 2.0 - 1.0, fy * 2.0 - 1.0) / 0.96;
                    if p.length_sq() > 1.0 {
                        continue;
                    }
                    cov += 1.0;
                    let dark = point_in_poly(&outline, p)
                        || dist_to_segment(p, s0, s1) <= sw * 0.5;
                    let cut = notches
                        .iter()
                        .any(|(c, rr)| (p - *c).length() <= *rr);
                    let light = dark && dist_to_segment(p, q0, q1) <= qw * 0.5;
                    let col = if dark && !cut && !light {
                        FEATHER_COL
                    } else {
                        accent()
                    };
                    sum[0] += col.r() as f32;
                    sum[1] += col.g() as f32;
                    sum[2] += col.b() as f32;
                }
            }
            if cov > 0.0 {
                rgba.push((sum[0] / cov) as u8);
                rgba.push((sum[1] / cov) as u8);
                rgba.push((sum[2] / cov) as u8);
                rgba.push((255.0 * cov / total) as u8);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

fn decode_texture(ctx: &egui::Context, url: &str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture(url, color, egui::TextureOptions::LINEAR))
}

/// Нативный диалог выбора изображения (PNG/JPEG) на Windows.
#[cfg(windows)]
fn pick_image_file() -> Option<String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    // Фильтр: описание\0маска\0...\0\0
    let filter: Vec<u16> = "Изображения PNG и JPEG\0*.png;*.jpg;*.jpeg\0\0"
        .encode_utf16()
        .collect();
    let title = wide("Выберите изображение для фона");
    let mut file = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(0);
    if len == 0 {
        return None;
    }
    let os = std::ffi::OsString::from_wide(&file[..len]);
    let s = os.to_string_lossy().to_string();
    (!s.trim().is_empty()).then_some(s)
}

#[cfg(not(windows))]
fn pick_image_file() -> Option<String> {
    None
}

/// Ползунок масштаба (например 0.6…1.8×) с подписью текущего значения.
fn settings_scale_slider(
    ui: &mut egui::Ui,
    val: &mut f32,
    label: &str,
    hint: &str,
    lo: f32,
    hi: f32,
) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = 230.0;
        changed = ui
            .add(
                egui::Slider::new(val, lo..=hi)
                    .fixed_decimals(2)
                    .text(label)
                    .suffix("×"),
            )
            .on_hover_text(hint)
            .changed();
    });
    ui.label(
        RichText::new(format!("Сейчас: {:.2}×", *val))
            .size(11.5)
            .color(muted()),
    );
    ui.add_space(2.0);
    changed
}

/// Выбор места часов для одной витрины («Винил», «Постер», «Волны»).
fn stage_clock_setting_ui(ui: &mut egui::Ui, label: &str, pos: &mut StageClockPos) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(label).size(12.5).color(txt()));
        for p in StageClockPos::all() {
            changed |= ui.radio_value(pos, p, p.label()).changed();
        }
    });
    changed
}

/// Настройка фона для одной витрины: «Альбом» / «Исполнитель» /
/// «Своё изображение» + тематические фоны этой витрины (`themes`),
/// ползунок затемнения фона (`dim`, 0..=1) и выбор файла PNG/JPEG
/// для «Своего изображения».
fn backdrop_setting_ui(
    ui: &mut egui::Ui,
    label: &str,
    pref: &mut BackdropPref,
    themes: &[BackdropKind],
    dim: &mut f32,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new(label).size(12.5).color(txt()));
        let mut kinds: Vec<BackdropKind> = BackdropKind::all().to_vec();
        for &theme in themes {
            if !kinds.contains(&theme) {
                kinds.push(theme);
            }
        }
        // Если в settings.json вручную указан чужой тематический фон —
        // всё равно показываем его выбранным, чтобы можно было переключить.
        if pref.kind.is_theme() && !kinds.contains(&pref.kind) {
            kinds.push(pref.kind);
        }
        for kind in kinds {
            changed |= ui
                .radio_value(&mut pref.kind, kind, kind.label())
                .on_hover_text(kind.hint())
                .changed();
        }
    });
    // Затемнение фона: 0% — совсем без затемнения, 100% — как обычно.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = 190.0;
            changed |= ui
                .add(
                    egui::Slider::new(dim, 0.0..=1.0)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                        .text("Затемнение фона"),
                )
                .on_hover_text(
                    "Насколько затемнять фон, чтобы поверх него читался текст. \
                     0% — фон без затемнения, 100% — как обычно.",
                )
                .changed();
        });
        ui.label(
            RichText::new("0% — фон как есть, 100% — как обычно")
                .size(11.0)
                .color(muted()),
        );
    });
    if pref.kind == BackdropKind::Custom {
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Выбрать файл…").size(12.0).color(txt()))
                        .fill(card())
                        .corner_radius(6),
                )
                .on_hover_text("Выбрать изображение PNG или JPEG")
                .clicked()
            {
                if let Some(path) = pick_image_file() {
                    pref.file = path;
                    changed = true;
                }
            }
            let name = if pref.file.trim().is_empty() {
                "файл не выбран".to_string()
            } else {
                std::path::Path::new(pref.file.trim())
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| pref.file.clone())
            };
            if !pref.file.trim().is_empty() {
                ui.label(RichText::new(name).size(11.5).color(txt()))
                    .on_hover_text(pref.file.clone());
                if ui.small_button("Сбросить").clicked() {
                    pref.file.clear();
                    changed = true;
                }
            } else {
                ui.label(RichText::new(name).size(11.5).color(muted()));
            }
        });
        ui.label(
            RichText::new(
                "PNG или JPEG. Пока файл не выбран или не читается, на фоне остаётся обложка.",
            )
            .size(11.0)
            .color(muted()),
        );
    }
    changed
}

fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Ok(data) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts.font_data.insert(
            "segoe".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(data)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".to_owned());
    }
    // Символьный Segoe — запасной шрифт для значков вроде ⌂, которых нет в основном.
    if let Ok(data) = std::fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
        fonts.font_data.insert(
            "sym".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(data)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("sym".to_owned());
    }
    // Корейский запасной шрифт: в Segoe UI нет хангыля, поэтому корейские
    // названия треков, имена исполнителей и текст песен иначе превращаются
    // в квадратики.
    if let Ok(data) = std::fs::read(r"C:\Windows\Fonts\malgun.ttf") {
        fonts.font_data.insert(
            "kr".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(data)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("kr".to_owned());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("kr".to_owned());
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::dark();
    v.panel_fill = bg();
    v.window_fill = sidebar();
    v.extreme_bg_color = extreme();
    v.window_stroke = Stroke::new(1.0_f32, stroke_col());
    v.override_text_color = Some(txt());
    v.selection.bg_fill = accent();
    v.selection.stroke = Stroke::new(1.0_f32, on_accent());
    v.widgets.inactive.bg_fill = card();
    v.widgets.hovered.bg_fill = card_hover();
    v.widgets.active.bg_fill = card_hover();
    v.widgets.inactive.weak_bg_fill = card();
    v.widgets.hovered.weak_bg_fill = card_hover();
    v.widgets.active.weak_bg_fill = card_hover();
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, stroke_col());
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, stroke_col());
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, stroke_col());
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, stroke_col());
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, txt());
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, txt());
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, txt());
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, txt());
    style.visuals = v;
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    ctx.set_style(style);
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Смена основного цвета или акцента перекрашивает и стандартные виджеты egui.
        let sig = (
            MAIN_RGB.load(Ordering::Relaxed),
            ACCENT_RGB.load(Ordering::Relaxed),
        );
        if sig != self.theme_sig {
            self.theme_sig = sig;
            style(ctx);
            ctx.request_repaint();
        }
        // Настройки пишем на диск с небольшой задержкой — при перетаскивании
        // края панели они меняются каждый кадр.
        // Красный кружок (или Alt+F4) прячет окно в трей, а выходит
        // только пункт «Выход» в меню значка (или настройка отключена).
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.settings.close_to_tray
            && self.screen == Screen::Main
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray();
        }
        if let Some(t) = self.settings_dirty {
            if t.elapsed() >= Duration::from_millis(600) {
                self.settings_dirty = None;
                self.settings.save();
            }
        }
        self.pump();
        if std::env::var_os("SPOTYLITE_MINI").is_some() && !self.mini_open {
            self.toggle_mini();
        }
        if self.screen == Screen::Main {
            self.maybe_lyrics();
        }
        if let Some(due) = self.search_due {
            if due.elapsed() >= Duration::from_millis(350) {
                self.search_due = None;
                self.fire_search();
            }
        }
        match self.screen {
            Screen::Login => self.login_ui(ctx),
            Screen::LoggingIn => self.logging_ui(ctx),
            Screen::SoloistKey => self.soloist_key_ui(ctx),
            Screen::Main => self.main_ui(ctx),
        }
        if self.screen == Screen::Main {
            self.playlist_dialog(ctx);
            self.pl_delete_dialog(ctx);
        }
        if self.screen == Screen::Main && self.mini_open {
            self.mini_player(ctx);
        }
        if self.screen == Screen::Main && self.dj_chat {
            self.dj_chat_ui(ctx);
        }
        if self.screen == Screen::Main {
            let now = Instant::now();
            // Мини-плеер — тоже активное окно: пока он открыт, опрашиваем часто,
            // даже если главное окно свёрнуто.
            let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true)) || self.mini_open;
            let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
            let mut near_end: Option<u64> = None;
            if (!minimized || self.mini_open) && self.device_id.is_some() {
                // Конец трека близко: к этому моменту позиция в self.pos
                // могла устареть на пару секунд (опрос раз в 2.5 с), поэтому
                // перед самым концом спрашиваем чаще — иначе оптимистичное
                // переключение запоздает на величину этого отставания.
                let play_dur = self.play_dur();
                near_end = if self.playing
                    && !self.dj
                    && !self.dj_talk
                    && !self.seeking
                    && self.pending_confirm.is_none()
                    && play_dur > 0
                {
                    let p = self.pos as u64 + self.pos_at.elapsed().as_millis() as u64;
                    let left = (play_dur as u64).saturating_sub(p);
                    if left < 3500 && self.next_candidate().is_some() {
                        Some(left)
                    } else {
                        None
                    }
                } else {
                    None
                };
                // Опрос — главный расход квоты Spotify. Пока окно в фокусе,
                // спрашиваем часто (позицию и трек); в фоне — редко, а когда
                // окно свёрнуто, не спрашиваем вовсе.
                let interval = if self.fast_poll {
                    Duration::from_millis(1200)
                } else if self.pending_confirm.is_some() {
                    // Ждём подтверждения следующего трека — опрашиваем чаще,
                    // пока Spotify не сообщит, что заиграл именно он.
                    Duration::from_millis(400)
                } else if !focused {
                    Duration::from_secs(12)
                } else if near_end.is_some() {
                    Duration::from_millis(450)
                } else if self.dj && self.playing {
                    // DJ проговаривает вставки между треками — их надо успеть поймать.
                    Duration::from_millis(1500)
                } else if self.playing {
                    Duration::from_millis(2500)
                } else {
                    Duration::from_millis(5000)
                };
                if !self.state_pending && now.duration_since(self.last_poll) >= interval {
                    self.last_poll = now;
                    self.state_pending = true;
                    self.ctrl(api::Req::PlayerState);
                }
            }
            if self.profile.id.is_empty()
                && now.duration_since(self.last_profile_poll) >= Duration::from_secs(900)
            {
                self.last_profile_poll = now;
                self.req(api::Req::Profile);
            }
            if self.device_id.is_none()
                && now.duration_since(self.last_dev_poll) >= Duration::from_secs(3)
            {
                self.last_dev_poll = now;
                self.ctrl(api::Req::Devices);
            }
            ctx.request_repaint_after(Duration::from_millis(250));
            // Конец трека: просыпаемся ровно к нему, чтобы сразу показать
            // заранее загруженный следующий трек, не дожидаясь тика в 250 мс.
            if let Some(left) = near_end {
                if left > 0 && left < 1500 {
                    ctx.request_repaint_after(Duration::from_millis(left + 15));
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(tx) = &self.pl_tx {
            let _ = tx.send(player::Cmd::Shutdown);
        }
        let _ = self.discord_tx.send(discord::Cmd::Quit);
        shell::shutdown();
    }
}

fn main() -> eframe::Result<()> {
    // Режим установщика: helper-копия ждёт выхода старого процесса,
    // подменяет exe и запускает новую версию.
    if let Some((new_exe, target, old_pid)) = update::helper_args() {
        update::run_helper(&new_exe, &target, old_pid);
        return Ok(());
    }
    update::cleanup_stale();
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn"),
    )
    .init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([900.0, 600.0])
            // Системный заголовок не нужен: рисуем свой «светофор» как в macOS.
            .with_decorations(false)
            // Обычное окно, не «поверх всех».
            .with_window_level(egui::WindowLevel::Normal)
            .with_icon(brand_icon(64))
            .with_title("spotylite"),
        ..Default::default()
    };
    eframe::run_native(
        "spotylite",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
