//! Клиент Spotify Web API (поиск, плейлисты, любимые треки, обложки)
//! и управление устройством воспроизведения (Spotify Soloist).
use crate::oauth::{self, Tokens};
use crate::player;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Плейлист «DJ» — официальный режим Spotify, где подбором треков
/// управляет сам сервис. Это единственный способ включить DJ через API.
pub const DJ_CONTEXT: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";

/// Скрытый плейлист, в котором Spotify хранит «Любимые треки» пользователя.
/// Нужен как запасной источник: `/me/tracks` часто упирается в дневную квоту.
const LIKED_PLAYLIST: &str = "/playlists/37i9dQZF1F5p3rmiWPIYgZ/items";

/// Персональные «Миксы дня» Spotify (шесть штук). Это те же плейлисты,
/// которые приложение Spotify показывает в разделе «Для тебя».
const HOME_DAILY: &[&str] = &[
    "37i9dQZF1E38GmBXKqN4EN",
    "37i9dQZF1E38QVjgz3WvuA",
    "37i9dQZF1E36CHqeg2vPHx",
    "37i9dQZF1E35TSEpIBqqNT",
    "37i9dQZF1E38eGkjiSg2UJ",
    "37i9dQZF1E38DznGt1q1jq",
];

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub uri: String,
    pub name: String,
    pub artists: String,
    pub album: String,
    /// Маленькая обложка (64×64) — для списков треков.
    pub image: Option<String>,
    /// Крупная обложка — для нижней панели «сейчас играет».
    pub image_big: Option<String>,
    pub duration_ms: u32,
    /// Год выхода альбома (Spotify отдаёт `album.release_date`).
    #[serde(default)]
    pub release_year: Option<u16>,
    /// id первого исполнителя — чтобы открыть его страницу по клику.
    #[serde(default)]
    pub artist_id: Option<String>,
    /// Названия исполнителей по отдельности (в порядке Spotify) — чтобы
    /// кликабельно было каждое имя, а не только первое.
    #[serde(default)]
    pub artist_names: Vec<String>,
    /// id исполнителей в том же порядке, что и `artist_names`.
    #[serde(default)]
    pub artist_ids: Vec<String>,
    /// id альбома Spotify (если известен) — для перехода к релизу.
    #[serde(default)]
    pub album_id: Option<String>,
    /// Трек помечен как «18+» (в Spotify — explicit).
    #[serde(default)]
    pub explicit: bool,
}

impl Track {
    /// Пары «имя, id» для каждого исполнителя. Старые кэши без отдельных
    /// массивов разбираются по строке `artists` (id — только у первого).
    pub fn artist_list(&self) -> Vec<(String, String)> {
        if !self.artist_names.is_empty() && self.artist_names.len() == self.artist_ids.len() {
            return self
                .artist_names
                .iter()
                .cloned()
                .zip(self.artist_ids.iter().cloned())
                .filter(|(n, _)| !n.trim().is_empty())
                .collect();
        }
        let names: Vec<String> = self
            .artists
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !self.artist_ids.is_empty() && self.artist_ids.len() == names.len() {
            return names.into_iter().zip(self.artist_ids.iter().cloned()).collect();
        }
        names
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let id = if i == 0 {
                    self.artist_id.clone().unwrap_or_default()
                } else {
                    self.artist_ids.get(i).cloned().unwrap_or_default()
                };
                (n, id)
            })
            .collect()
    }
}

/// Новый релиз (альбом, сингл, EP) для выпадающего меню «звоночка».
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct NewRelease {
    pub name: String,
    /// Основной исполнитель — по нему открывается/фильтруется релиз.
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artist_id: String,
    /// Все исполнители строкой для показа в списке.
    #[serde(default)]
    pub artists: String,
    /// id релиза в Spotify; пустой — релиз собран локально из «Любимых».
    #[serde(default)]
    pub album_id: String,
    pub image: Option<String>,
    /// «Альбом», «Сингл», «EP».
    #[serde(default)]
    pub kind: String,
    /// Дата выхода `YYYY-MM-DD` (иногда только год).
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub year: Option<u16>,
}

/// Релиз исполнителя (альбом, сингл, сборник) в его дискографии.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Album {
    /// Пустой id — релиз собран локально из библиотеки (без Spotify).
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub image: Option<String>,
    pub year: Option<u16>,
    pub total: u32,
    /// «Альбом», «Сингл» или «Сборник».
    #[serde(default)]
    pub kind: String,
}

/// Страница исполнителя: шапка, популярные треки и релизы.
/// Треки релизов отдельно НЕ загружаются — только при открытии релиза.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub image: Option<String>,
    #[serde(default)]
    pub followers: u64,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub top: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<Album>,
    /// Подписан ли пользователь на исполнителя (из /me/following/contains).
    #[serde(default)]
    pub following: bool,
    /// Данные из Spotify; false — локальная подборка из библиотеки
    /// (Spotify недоступен из региона или у трека не было id исполнителя).
    #[serde(default)]
    pub online: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub image: Option<String>,
    pub total: u32,
    #[serde(default)]
    pub description: String,
}

/// Одна карточка на главной: плейлист Spotify или локально собранная
/// подборка (если Spotify не отдаёт редакционные плейлисты в регионе).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct HomeItem {
    pub pl: Playlist,
    /// Треки есть только у локальных подборок — их не нужно запрашивать.
    #[serde(default)]
    pub tracks: Vec<Track>,
}

/// Раздел главной страницы: подборки Spotify («Миксы дня», «Итоги года»).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct HomeSection {
    pub title: String,
    pub items: Vec<HomeItem>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub image: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub is_active: bool,
}

/// Строка текста песни. `ms` — когда её петь (0, если текст без синхронизации).
#[derive(Clone, Debug, Default)]
pub struct LyricLine {
    pub ms: u32,
    pub text: String,
}

/// Текст песни с lrclib.net (Spotify через API текст не отдаёт).
#[derive(Clone, Debug, Default)]
pub struct Lyrics {
    /// URI трека, к которому относится текст.
    pub uri: String,
    /// true — есть отметки времени, можно подсвечивать текущую строку.
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub playing: bool,
    pub shuffle: bool,
    /// URI текущего контекста (плейлист/коллекция) — по нему видно, включён ли DJ.
    pub context: String,
    pub progress_ms: u32,
    pub duration_ms: u32,
    pub volume: Option<u8>,
    /// id устройства, которое сейчас реально играет.
    pub active_device: Option<String>,
    /// Тип текущего элемента: «track», «episode» или пусто (буферизация).
    pub item_kind: String,
    /// Что Spotify считает играющим: track / episode / ad / unknown.
    pub playing_type: String,
    pub track: Option<Track>,
}

pub enum Req {
    Search(String),
    Playlists,
    /// Подборки Spotify для главной: миксы дня и итоги года.
    /// В скобках — id плейлистов «Твой топ» из настроек (если пользователь
    /// вставил ссылки на них).
    HomeSections(Vec<String>),
    /// Обновить только блок «Плейлисты года» по ссылкам из настроек.
    YearPlaylists(Vec<String>),
    /// Собрать настоящие «Миксы дня» через Soloist (Web API метаданные
    /// плейлистов в России не отдаёт).
    RealDaily(String),
    PlaylistTracks(String),
    /// Страница исполнителя. Пустой id — собрать из библиотеки по имени.
    Artist { id: String, name: String },
    /// Треки релиза — запрашиваются только когда пользователь открыл его.
    /// Пустой id — отфильтровать из библиотеки по названию и исполнителю.
    Album { id: String, name: String, artist: String },
    Liked,
    Profile,
    Image(String),
    /// Только фото исполнителя для фона витрины (без топ-треков и релизов).
    ArtistImage { key: String, id: String, name: String },
    ToggleLike(String, bool),
    /// Создать плейлист в аккаунте `user`.
    CreatePlaylist {
        user: String,
        name: String,
        desc: String,
        public: bool,
    },
    /// Добавить трек в очередь воспроизведения (правый клик по треку).
    QueueTrack { track: Track, device: String },
    /// Добавить трек в плейлист пользователя.
    AddToPlaylist {
        playlist_id: String,
        playlist_name: String,
        uri: String,
    },
    /// Убрать трек из плейлиста пользователя.
    RemoveFromPlaylist {
        playlist_id: String,
        playlist_name: String,
        uri: String,
    },
    /// Изменить сведения о плейлисте (название и описание).
    EditPlaylist { id: String, name: String, desc: String },
    /// Удалить плейлист (отписаться от него).
    DeletePlaylist { id: String },
    /// Подписаться на исполнителя или отписаться от него.
    FollowArtist { id: String, follow: bool },
    /// Узнать, подписан ли пользователь на исполнителя (тихо, без баннера).
    FollowStatus { id: String },

    // управление воспроизведением
    Devices,
    PlayerState,
    /// Текст песни с lrclib.net по названию, исполнителю и длительности.
    Lyrics {
        uri: String,
        title: String,
        artist: String,
        album: String,
        duration_ms: u32,
    },
    /// Недавно прослушанные треки.
    Recent,
    /// Новые релизы (альбомы и синглы) для звоночка.
    NewReleases,
    /// Переключить воспроизведение на выбранное устройство.
    Transfer(String),
    Play {
        device: String,
        uris: Option<Vec<String>>,
        context: Option<String>,
        offset_pos: Option<usize>,
        offset_uri: Option<String>,
    },
    Pause(String),
    Resume(String),
    Next(String),
    Prev(String),
    Seek(String, u32),
    SetVolume(String, u8),
    Shuffle(String, bool),
    /// Включить режим DJ (Spotify сам подбирает и миксует треки).
    Dj(String),
    /// Найти трек, похожий на текущий, и добавить его в очередь.
    Similar {
        device: String,
        artist: String,
        current: String,
        heard: Vec<String>,
    },
}

pub enum Evt {
    /// Запрос, по которому получены результаты, и сами треки.
    Search(String, Vec<Track>),
    Playlists(Vec<Playlist>),
    HomeSections(Vec<HomeSection>),
    Artist(Artist),
    /// id релиза и его треки (для локального релиза id пустой).
    AlbumTracks(String, Vec<Track>),
    Tracks(Vec<Track>),
    /// Порция любимых треков и признак, что это последняя порция.
    LikedPage(Vec<Track>, bool),
    Profile(Profile),
    /// Ссылка на фото исполнителя для фона витрин (None — не нашли).
    ArtistImage { key: String, url: Option<String> },
    Image(String, Vec<u8>),
    /// Обложка не скачалась — попробуем позже (сеть бывает нестабильной).
    ImageFailed(String),
    Error(String),
    Likes(Vec<(String, bool)>),
    Devices(Vec<Device>),
    Player(Option<PlayerState>),
    /// Текст песни (пустые lines — не нашли).
    Lyrics(Lyrics),
    /// Недавно прослушанные треки.
    Recent(Vec<Track>),
    /// Новые релизы (альбомы и синглы) для звоночка.
    NewReleases(Vec<NewRelease>),
    /// Похожий трек поставлен в очередь (для подсказки в интерфейсе).
    Queued(Track),
    /// Короткое уведомление в интерфейсе.
    Toast(String),
    /// Сведения о плейлисте изменены: id, новое название, описание.
    PlaylistUpdated(String, String, String),
    /// Плейлист удалён из библиотеки: id.
    PlaylistDeleted(String),
    /// Трек убран из плейлиста: id плейлиста и uri трека.
    PlaylistItemRemoved(String, String),
    /// Плейлист создан — интерфейс сразу добавляет его в список.
    PlaylistCreated(Playlist),
    /// Подписка на исполнителя изменена: id и новое состояние.
    ArtistFollowed(String, bool),
    /// Состояние подписки на исполнителя (ответ на FollowStatus).
    ArtistFollowStatus(String, bool),
}

fn track_from(v: &serde_json::Value) -> Option<Track> {
    let uri = v.get("uri")?.as_str()?.to_string();
    if !uri.starts_with("spotify:track:") {
        return None;
    }
    let (artists, artist_names, artist_ids) = match v.get("artists").and_then(|a| a.as_array()) {
        Some(a) => {
            let mut names: Vec<String> = Vec::new();
            let mut ids: Vec<String> = Vec::new();
            for x in a {
                let Some(n) = x.get("name").and_then(|n| n.as_str()) else {
                    continue;
                };
                if n.trim().is_empty() {
                    continue;
                }
                names.push(n.to_string());
                ids.push(
                    x.get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string(),
                );
            }
            (names.join(", "), names, ids)
        }
        None => (String::new(), Vec::new(), Vec::new()),
    };
    let images = v
        .get("album")
        .and_then(|a| a.get("images"))
        .and_then(|i| i.as_array());
    let image = images
        .and_then(|i| i.last())
        .and_then(|x| x.get("url"))
        .and_then(|u| u.as_str())
        .map(String::from);
    let image_big = images
        .and_then(|i| i.first())
        .and_then(|x| x.get("url"))
        .and_then(|u| u.as_str())
        .map(String::from);
    let artist_id = artist_ids.first().filter(|s| !s.is_empty()).cloned();
    let album_id = v
        .get("album")
        .and_then(|a| a.get("id"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
    Some(Track {
        uri,
        name: v.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
        artists,
        album: v
            .get("album")
            .and_then(|a| a.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string(),
        image,
        image_big,
        duration_ms: v.get("duration_ms").and_then(|d| d.as_u64()).unwrap_or(0) as u32,
        release_year: v
            .get("album")
            .and_then(|a| a.get("release_date"))
            .and_then(|d| d.as_str())
            .and_then(|d| d.get(..4))
            .and_then(|y| y.parse::<u16>().ok()),
        artist_id,
        artist_names,
        artist_ids,
        album_id,
        explicit: v.get("explicit").and_then(|x| x.as_bool()).unwrap_or(false),
    })
}

fn tracks_from_items(v: &serde_json::Value) -> Vec<Track> {
    v.get("items")
        .and_then(|i| i.as_array())
        .map(|items| {
            items
                .iter()
                // старый формат: {track: {...}}, новый (/items): {item: {...}}
                .filter_map(|it| it.get("item").or_else(|| it.get("track")).or(Some(it)))
                .filter_map(track_from)
                .collect()
        })
        .unwrap_or_default()
}

/// Треки из массива `v[field]` (например, `tracks` у top-tracks).
fn tracks_from_array(v: &serde_json::Value, field: &str) -> Vec<Track> {
    v.get(field)
        .and_then(|t| t.as_array())
        .map(|a| a.iter().filter_map(track_from).collect())
        .unwrap_or_default()
}

/// Релиз из объекта Spotify (`album_type` → по-русски).
fn album_from(v: &serde_json::Value) -> Option<Album> {
    let id = v.get("id")?.as_str()?.to_string();
    let image = v
        .get("images")
        .and_then(|i| i.as_array())
        .and_then(|i| i.get(1).or_else(|| i.first()))
        .and_then(|x| x.get("url"))
        .and_then(|u| u.as_str())
        .map(String::from);
    let kind = match v.get("album_type").and_then(|x| x.as_str()) {
        Some("single") => "Сингл",
        Some("compilation") => "Сборник",
        Some("appears_on") => "Сборник",
        _ => "Альбом",
    };
    Some(Album {
        id,
        name: v
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("Релиз")
            .to_string(),
        image,
        year: v
            .get("release_date")
            .and_then(|d| d.as_str())
            .and_then(|d| d.get(..4))
            .and_then(|y| y.parse::<u16>().ok()),
        total: v
            .get("total_tracks")
            .and_then(|t| t.as_u64())
            .unwrap_or(0) as u32,
        kind: kind.to_string(),
    })
}

/// Есть ли исполнитель среди перечисленных имён.
fn has_artist(t: &Track, artist: &str) -> bool {
    let a = artist.trim().to_lowercase();
    !a.is_empty()
        && t.artist_list()
            .iter()
            .any(|(n, _)| n.trim().to_lowercase() == a)
}

/// Локальная страница исполнителя: только то, что уже есть в кэше
/// «Любимых» (когда Spotify из региона не отдаёт каталог).
fn local_artist_tracks(artist: &str) -> Vec<Track> {
    cache_load::<Vec<Track>>("liked")
        .map(|(_, list)| list)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| has_artist(t, artist))
        .collect()
}

/// Группируем локальные треки в релизы по названию альбома.
fn local_albums(tracks: &[Track]) -> Vec<Album> {
    let mut groups: Vec<Album> = Vec::new();
    for t in tracks {
        if t.album.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|a| a.name == t.album) {
            Some(a) => a.total += 1,
            None => groups.push(Album {
                id: String::new(),
                name: t.album.clone(),
                image: t.image_big.clone().or_else(|| t.image.clone()),
                year: t.release_year,
                total: 1,
                kind: "Альбом".to_string(),
            }),
        }
    }
    // Сначала свежие релизы (у неизвестных года — в конце).
    groups.sort_by(|a, b| b.year.cmp(&a.year).then_with(|| a.name.cmp(&b.name)));
    groups
}

fn local_artist(id: &str, name: &str) -> Artist {
    let all = local_artist_tracks(name);
    let top: Vec<Track> = all.iter().take(30).cloned().collect();
    Artist {
        id: id.to_string(),
        name: name.to_string(),
        image: mix_cover(&top),
        followers: 0,
        genres: Vec::new(),
        albums: local_albums(&all),
        top,
        following: false,
        online: false,
    }
}

fn local_album_tracks(name: &str, artist: &str) -> Vec<Track> {
    cache_load::<Vec<Track>>("liked")
        .map(|(_, list)| list)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| {
            t.album.eq_ignore_ascii_case(name)
                && (artist.is_empty() || has_artist(t, artist))
        })
        .collect()
}

/// Если Spotify отказал из-за нехватки прав OAuth, подсказываем переподключиться.
fn scope_hint(e: String, action: &str) -> String {
    let low = e.to_lowercase();
    if low.contains("scope") || low.contains("insufficient") {
        format!(
            "Spotify не разрешил {action}: не хватает прав. \
             Настройки → Аккаунт → «Переподключить Spotify»."
        )
    } else if low.contains("403") || low.contains("forbidden") {
        format!(
            "Spotify запретил {action} (403). \
             Переподключи Spotify: Настройки → Аккаунт."
        )
    } else {
        e
    }
}

fn playlist_from(v: &serde_json::Value) -> Option<Playlist> {
    let id = v.get("id")?.as_str()?.to_string();
    let image = v
        .get("images")
        .and_then(|i| i.as_array())
        .and_then(|i| i.get(1).or_else(|| i.first()))
        .and_then(|x| x.get("url"))
        .and_then(|u| u.as_str())
        .map(String::from);
    Some(Playlist {
        id,
        name: v
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("Плейлист")
            .to_string(),
        image,
        total: v
            .get("tracks")
            .or_else(|| v.get("items"))
            .and_then(|t| t.get("total"))
            .and_then(|t| t.as_u64())
            .unwrap_or(0) as u32,
        description: v
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// Названия подборок Spotify приходят на английском — переводим знакомые.
fn localize_playlist_name(name: &str) -> String {
    if let Some(n) = name.strip_prefix("Daily Mix ") {
        format!("Микс дня {}", n.trim_start_matches('#').trim())
    } else if let Some(n) = name.strip_prefix("Микс дня #") {
        format!("Микс дня {}", n.trim())
    } else if let Some(n) = name.strip_prefix("Микс дня\u{a0}#") {
        format!("Микс дня {}", n.trim())
    } else if let Some(y) = name.strip_prefix("Your Top Songs ") {
        format!("Твой топ {y}")
    } else {
        name.to_string()
    }
}

/// Номер суток — чтобы подборки обновлялись раз в день, а не каждый запуск.
fn day_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0)
}

fn mix_cover(tracks: &[Track]) -> Option<String> {
    tracks
        .iter()
        .find_map(|t| t.image_big.clone().or_else(|| t.image.clone()))
}

/// Трек из объекта `item` в JSON Soloist (очередь / «сейчас играет»).
fn soloist_item_track(item: &serde_json::Value) -> Option<Track> {
    let uri = item.get("uri")?.as_str()?.to_string();
    if !uri.starts_with("spotify:track:") {
        return None;
    }
    let name = item
        .pointer("/decorations/identity/name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // В Soloist у исполнителя есть uri вида spotify:artist:<id> — берём id.
    let dec = item.get("decorations").unwrap_or(item);
    let mut artist_names: Vec<String> = Vec::new();
    let mut artist_ids: Vec<String> = Vec::new();
    if let Some(arr) = dec.get("creators").and_then(|c| c.as_array()) {
        for x in arr {
            let Some(n) = x
                .pointer("/entity/decorations/identity/name")
                .and_then(|n| n.as_str())
            else {
                continue;
            };
            if n.trim().is_empty() {
                continue;
            }
            let id = x
                .pointer("/entity/uri")
                .and_then(|u| u.as_str())
                .and_then(|u| u.strip_prefix("spotify:artist:"))
                .or_else(|| {
                    x.pointer("/entity/id")
                        .and_then(|u| u.as_str())
                        .and_then(|u| u.strip_prefix("spotify:artist:"))
                })
                .unwrap_or("")
                .to_string();
            artist_names.push(n.to_string());
            artist_ids.push(id);
        }
    }
    let artists = artist_names.join(", ");
    let album = dec
        .pointer("/parent/entity/decorations/identity/name")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let album_id = dec
        .pointer("/parent/entity/uri")
        .and_then(|u| u.as_str())
        .and_then(|u| u.strip_prefix("spotify:album:"))
        .map(String::from);
    let covers = item
        .pointer("/decorations/visual_identity/cover")
        .and_then(|c| c.as_array());
    let pick = |size: &str| -> Option<String> {
        covers?
            .iter()
            .find(|x| x.get("size").and_then(|s| s.as_str()) == Some(size))
            .and_then(|x| x.get("url"))
            .and_then(|u| u.as_str())
            .map(String::from)
    };
    let image = pick("small");
    let image_big = pick("xlarge")
        .or_else(|| pick("large"))
        .or_else(|| image.clone());
    let artist_id = artist_ids.first().filter(|s| !s.is_empty()).cloned();
    Some(Track {
        uri,
        name,
        artists,
        album,
        image,
        image_big,
        duration_ms: dec
            .get("playback")
            .and_then(|p| p.get("duration_ms"))
            .and_then(|d| d.as_u64())
            .unwrap_or(0) as u32,
        release_year: None,
        artist_id,
        artist_names,
        artist_ids,
        album_id,
        explicit: false,
    })
}

/// Своя «подборка дня»: детерминированно перемешанный кусок любимых треков.
fn local_mix(day: u64, n: usize, liked: &[Track], take: usize) -> Option<HomeItem> {
    if liked.is_empty() {
        return None;
    }
    let mut seed = day
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (n as u64).wrapping_mul(0xd1b5_4a32_d192_ed03);
    let mut idx: Vec<usize> = (0..liked.len()).collect();
    for i in (1..idx.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed % (i as u64 + 1)) as usize;
        idx.swap(i, j);
    }
    let tracks: Vec<Track> = idx
        .into_iter()
        .take(take)
        .map(|k| liked[k].clone())
        .collect();
    let total = tracks.len() as u32;
    Some(HomeItem {
        pl: Playlist {
            id: format!("local:{day}:{n}"),
            name: format!("Микс дня {n}"),
            image: mix_cover(&tracks),
            total,
            description: String::new(),
        },
        tracks,
    })
}

/// Перемешивание с фиксированным зерном: набор один и тот же в течение дня,
/// но порядок не совпадает с «Любимыми» (иначе выглядит как случайный список).
fn shuffle_with_seed<T>(items: &mut [T], seed: u64) {
    let mut s = seed | 1;
    for i in (1..items.len()).rev() {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = ((s >> 33) as usize) % (i + 1);
        items.swap(i, j);
    }
}

/// Свои «итоги года»: группируем любимые треки по году выхода альбома.
/// Если годы неизвестны (кэш без дат, а Spotify недоступен) — собираем
/// «Твой топ» из тех же любимых треков.
fn local_years(api: &Api, liked: &[Track]) -> (String, Vec<HomeItem>) {
    use std::collections::{BTreeMap, HashMap};
    let mut by_year: BTreeMap<u16, Vec<Track>> = BTreeMap::new();
    for t in liked {
        if let Some(y) = t.release_year {
            by_year.entry(y).or_default().push(t.clone());
        }
    }
    let known: usize = by_year.values().map(|v| v.len()).sum();

    // В кэше нет дат — спрашиваем Spotify (сработает не в каждом регионе).
    if known < 20 {
        let step = (liked.len() / 200).max(1);
        let sample: Vec<&Track> = liked.iter().step_by(step).collect();
        let ids: Vec<&str> = sample
            .iter()
            .filter_map(|t| t.uri.rsplit(':').next())
            .collect();
        let mut years: HashMap<&str, u16> = HashMap::new();
        for chunk in ids.chunks(50) {
            let query = chunk.join(",");
            let v = match api.get(&format!("/tracks?ids={query}")) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[api] годы: {e}");
                    break;
                }
            };
            let arr = match v.get("tracks").and_then(|t| t.as_array()) {
                Some(a) => a,
                None => break,
            };
            for (i, tv) in arr.iter().enumerate() {
                let year = tv
                    .get("album")
                    .and_then(|a| a.get("release_date"))
                    .and_then(|d| d.as_str())
                    .and_then(|d| d.get(..4))
                    .and_then(|y| y.parse::<u16>().ok());
                if let (Some(y), Some(id)) = (year, chunk.get(i)) {
                    years.insert(id, y);
                }
            }
        }
        for t in &sample {
            if t.release_year.is_some() {
                continue;
            }
            let id = match t.uri.rsplit(':').next() {
                Some(i) => i,
                None => continue,
            };
            if let Some(y) = years.get(id) {
                by_year.entry(*y).or_default().push((*t).clone());
            }
        }
    }

    let mut items = Vec::new();
    for (year, mut tracks) in by_year.into_iter().rev() {
        if tracks.len() < 10 {
            continue;
        }
        shuffle_with_seed(&mut tracks, day_seed() ^ ((year as u64) << 8));
        tracks.truncate(60);
        let total = tracks.len() as u32;
        items.push(HomeItem {
            pl: Playlist {
                id: format!("local:year:{year}"),
                name: format!("Твой топ {year}"),
                image: mix_cover(&tracks),
                total,
                description: String::new(),
            },
            tracks,
        });
        if items.len() == 2 {
            break;
        }
    }
    if !items.is_empty() {
        return ("Плейлисты года".to_string(), items);
    }

    // Годов нет — показываем «Твой топ» из свежих и избранных любимых.
    let mut out = Vec::new();
    if liked.len() >= 10 {
        let recent: Vec<Track> = liked.iter().take(60).cloned().collect();
        let total = recent.len() as u32;
        out.push(HomeItem {
            pl: Playlist {
                id: "local:top:recent".to_string(),
                name: "Твой топ — новое".to_string(),
                image: mix_cover(&recent),
                total,
                description: String::new(),
            },
            tracks: recent,
        });
        let step = (liked.len() / 60).max(1);
        let all: Vec<Track> = liked.iter().skip(step).step_by(step).take(60).cloned().collect();
        let total = all.len() as u32;
        out.push(HomeItem {
            pl: Playlist {
                id: "local:top:all".to_string(),
                name: "Твой топ — всё время".to_string(),
                image: mix_cover(&all),
                total,
                description: String::new(),
            },
            tracks: all,
        });
    }
    ("Твой топ".to_string(), out)
}

/// «Плейлисты года» по ссылкам пользователя. Название и обложку берём
/// с публичной страницы Spotify (oEmbed работает без токена и без VPN),
/// а если Web API доступен — уточняем количество треков.
fn link_year_items(api: &Api, links: &[String]) -> Vec<HomeItem> {
    let mut items = Vec::new();
    for (n, id) in links.iter().enumerate() {
        let mut pl = Playlist {
            id: id.clone(),
            name: format!("Твой топ {}", n + 1),
            image: None,
            total: 0,
            description: String::new(),
        };
        let embed = format!(
            "https://open.spotify.com/oembed?url=https://open.spotify.com/playlist/{id}"
        );
        if let Some(v) = api.oembed(&embed) {
            if let Some(t) = v.get("title").and_then(|x| x.as_str()) {
                pl.name = localize_playlist_name(t);
            }
            if let Some(t) = v.get("thumbnail_url").and_then(|x| x.as_str()) {
                pl.image = Some(t.to_string());
            }
        }
        if let Ok(v) = api.get(&format!("/playlists/{id}")) {
            if let Some(meta) = playlist_from(&v) {
                pl.name = localize_playlist_name(&meta.name);
                if meta.image.is_some() {
                    pl.image = meta.image;
                }
                pl.total = meta.total;
            }
        }
        items.push(HomeItem {
            pl,
            tracks: Vec::new(),
        });
        std::thread::sleep(Duration::from_millis(60));
    }
    items
}

/// Совпадает ли блок «Плейлисты года» в кэше с текущими ссылками.
fn years_match(list: &[HomeSection], links: &[String]) -> bool {
    let cur: Vec<String> = list
        .iter()
        .filter(|s| s.title == "Плейлисты года")
        .flat_map(|s| s.items.iter().map(|i| i.pl.id.clone()))
        .collect();
    if links.is_empty() {
        // Ссылки убрали — в кэше не должно остаться плейлистов по ссылкам.
        return cur.iter().all(|id| id.starts_with("local:"));
    }
    cur == links
}

/// Собрать «Плейлисты года»: ссылки из настроек → Wrapped из медиатеки →
/// локальная подборка из любимых.
fn build_year_items(api: &Api, links: &[String], liked: Option<&[Track]>) -> Vec<HomeItem> {
    if !links.is_empty() {
        return link_year_items(api, links);
    }
    let mut years: Vec<HomeItem> = Vec::new();
    if let Some((_, pls)) = cache_load::<Vec<Playlist>>("playlists") {
        for mut pl in pls {
            let n = pl.name.to_lowercase();
            if n.contains("your top songs")
                || n.starts_with("твой топ")
                || n.contains("саундтрек года")
                || n.contains("wrapped")
            {
                pl.name = localize_playlist_name(&pl.name);
                years.push(HomeItem {
                    pl,
                    tracks: Vec::new(),
                });
            }
        }
    }
    if years.is_empty() {
        if let Some(liked) = liked {
            years = local_years(api, liked).1;
        }
    }
    years
}

// ---------- дисковый кэш каталога ----------
//
// Каталог (плейлисты, их треки, «Любимые», профиль) меняется редко, а каждый
// его запрос тратит суточную квоту Spotify. Поэтому один раз сохраняем ответ
// на диск и при следующих запусках отдаём его без обращения к сети. Если запрос
// всё-таки нужен и падает — тоже показываем прошлый удачный ответ.

#[derive(serde::Serialize, serde::Deserialize)]
struct CacheFile<T> {
    saved: u64,
    items: T,
}

fn cache_path(name: &str) -> std::path::PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(base)
        .join("MoyPleer")
        .join("cache")
        .join(format!("{name}.json"))
}

fn cache_key(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Возвращает возраст кэша в секундах и сохранённые данные.
fn cache_load<T: serde::de::DeserializeOwned>(name: &str) -> Option<(u64, T)> {
    let text = std::fs::read_to_string(cache_path(&cache_key(name))).ok()?;
    let f: CacheFile<T> = serde_json::from_str(&text).ok()?;
    Some((now_secs().saturating_sub(f.saved), f.items))
}

fn cache_save<T: serde::Serialize>(name: &str, items: &T) {
    let path = cache_path(&cache_key(name));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let f = CacheFile { saved: now_secs(), items };
    match serde_json::to_string(&f) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&path, text) {
                eprintln!("[cache] {name}: {e}");
            }
        }
        Err(e) => eprintln!("[cache] {name}: {e}"),
    }
}

/// Состояние плеера до сбора треков — чтобы вернуть всё как было.
struct Playback {
    device: String,
    volume: Option<u8>,
    playing: bool,
    context: Option<String>,
    uri: Option<String>,
    pos: u64,
}

fn playback_snapshot(api: &Api, device: &str) -> Option<Playback> {
    let v = api
        .request(reqwest::Method::GET, "/me/player", None, None)
        .ok()
        .flatten()?;
    let dev = v
        .pointer("/device/id")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(device)
        .to_string();
    if dev.is_empty() {
        return None;
    }
    Some(Playback {
        device: dev,
        volume: v
            .pointer("/device/volume_percent")
            .and_then(|x| x.as_u64())
            .map(|x| x as u8),
        playing: v.get("is_playing").and_then(|x| x.as_bool()).unwrap_or(false),
        context: v
            .pointer("/context/uri")
            .and_then(|x| x.as_str())
            .map(String::from),
        uri: v
            .pointer("/item/uri")
            .and_then(|x| x.as_str())
            .map(String::from),
        pos: v.get("progress_ms").and_then(|x| x.as_u64()).unwrap_or(0),
    })
}

fn playback_restore(api: &Api, snap: &Playback) {
    let dev = snap.device.as_str();
    if let Some(vol) = snap.volume {
        let _ = api.request(
            reqwest::Method::PUT,
            &format!("/me/player/volume?volume_percent={vol}"),
            Some(&serde_json::json!({})),
            Some(dev),
        );
    }
    if let (Some(ctx), Some(uri)) = (&snap.context, &snap.uri) {
        let body = serde_json::json!({
            "context_uri": ctx,
            "offset": { "uri": uri },
            "position_ms": snap.pos,
        });
        let _ = api.request(reqwest::Method::PUT, "/me/player/play", Some(&body), Some(dev));
    }
    if !snap.playing {
        let _ = api.request(
            reqwest::Method::PUT,
            "/me/player/pause",
            Some(&serde_json::json!({})),
            Some(dev),
        );
    }
}

/// Проигрывает контекст через Soloist и собирает треки из очереди.
/// Web API из России не отдаёт содержимое плейлистов (403), а плеер
/// получает его целиком. Название контекста берём из ответа Soloist.
fn play_and_collect(api: &Api, device: &str, uri: &str) -> Option<(String, Vec<Track>)> {
    let body = serde_json::json!({
        "context_uri": uri,
        "offset": { "position": 0 },
        "position_ms": 0,
    });
    if let Err(e) = api.request(reqwest::Method::PUT, "/me/player/play", Some(&body), Some(device)) {
        eprintln!("[harvest] {uri}: {e}");
        return None;
    }

    let mut ctx_name = String::new();
    let mut ctx_tracks: Vec<Track> = Vec::new();
    for attempt in 0..3 {
        std::thread::sleep(Duration::from_millis(if attempt == 0 { 1300 } else { 1100 }));
        let now = match player::ctl_json(&["now", "--json"]) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[harvest] now: {e}");
                continue;
            }
        };
        if let Some(n) = now
            .pointer("/context/decorations/identity/name")
            .and_then(|v| v.as_str())
        {
            ctx_name = n.to_string();
        }
        let mut list: Vec<Track> = Vec::new();
        if let Some(cur) = now.get("item").and_then(soloist_item_track) {
            list.push(cur);
        }
        let q = match player::ctl_json(&["queue", "1000", "--json"]) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[harvest] queue: {e}");
                continue;
            }
        };
        let upcoming = q
            .get("upcoming")
            .and_then(|u| u.as_array())
            .cloned()
            .unwrap_or_default();
        for it in &upcoming {
            // В начале очереди Soloist лежат треки, добавленные вручную, — их пропускаем.
            if it.get("source").and_then(|s| s.as_str()) != Some("context") {
                continue;
            }
            if let Some(t) = it.get("item").and_then(soloist_item_track) {
                list.push(t);
            }
        }
        let mut seen = std::collections::HashSet::new();
        list.retain(|t| seen.insert(t.uri.clone()));
        ctx_tracks = list;
        if ctx_tracks.len() > 20 {
            break;
        }
    }
    if ctx_tracks.is_empty() {
        None
    } else {
        Some((ctx_name, ctx_tracks))
    }
}

/// Треки плейлиста по ссылке из настроек (Web API недоступен — идём через
/// Soloist). Воспроизведение и громкость возвращаем на место.
fn harvest_playlist(api: &Api, id: &str) -> Vec<Track> {
    let Some(snap) = playback_snapshot(api, "") else {
        eprintln!("[year] {id}: нет активного устройства");
        return Vec::new();
    };
    if snap.volume.is_some() {
        let _ = api.request(
            reqwest::Method::PUT,
            "/me/player/volume?volume_percent=0",
            Some(&serde_json::json!({})),
            Some(&snap.device),
        );
    }
    let uri = format!("spotify:playlist:{id}");
    let tracks = play_and_collect(api, &snap.device, &uri)
        .map(|(_, t)| t)
        .unwrap_or_default();
    playback_restore(api, &snap);
    tracks
}

/// Настоящие «Миксы дня» из Spotify. Web API в России не отдаёт метаданные
/// плейлистов, зато сам плеер Soloist получает полный список треков контекста.
/// На время сбора глушим звук и в конце возвращаем воспроизведение и громкость.
fn harvest_daily(api: &Api, device: &str) -> Vec<HomeItem> {
    let snap = playback_snapshot(api, device);
    if let Some(s) = &snap {
        if s.volume.is_some() {
            let _ = api.request(
                reqwest::Method::PUT,
                "/me/player/volume?volume_percent=0",
                Some(&serde_json::json!({})),
                Some(&s.device),
            );
        }
    }

    let mut items: Vec<HomeItem> = Vec::new();
    for (idx, id) in HOME_DAILY.iter().enumerate() {
        let uri = format!("spotify:playlist:{id}");
        let (ctx_name, ctx_tracks) = match play_and_collect(api, device, &uri) {
            Some(x) => x,
            None => {
                eprintln!("[daily] {id}: треки не получены");
                continue;
            }
        };
        let name = if ctx_name.is_empty() {
            format!("Микс дня {}", idx + 1)
        } else {
            localize_playlist_name(&ctx_name)
        };
        let total = ctx_tracks.len() as u32;
        eprintln!("[daily] {name}: {total} треков");
        items.push(HomeItem {
            pl: Playlist {
                id: id.to_string(),
                name: name.clone(),
                image: mix_cover(&ctx_tracks),
                total,
                description: String::new(),
            },
            tracks: ctx_tracks,
        });
    }

    if let Some(snap) = &snap {
        playback_restore(api, snap);
    }
    items
}

struct Api {
    cl: reqwest::blocking::Client,
    tokens: Arc<Mutex<Tokens>>,
}

impl Api {
    fn token(&self, force_refresh: bool) -> Result<String, String> {
        // Быстрый путь без блокировки: токен ещё свежий.
        {
            let t = self.tokens.lock().unwrap().clone();
            if !force_refresh && oauth::is_fresh(&t) {
                return Ok(t.access);
            }
        }
        // Обновление сериализуем: у нас несколько рабочих потоков, и
        // параллельный refresh мог бы «съесть» refresh-токен.
        static REFRESH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = REFRESH_LOCK.lock().unwrap();
        let t = self.tokens.lock().unwrap().clone();
        if !force_refresh && oauth::is_fresh(&t) {
            return Ok(t.access);
        }
        let fresh = oauth::refresh(&t)?;
        *self.tokens.lock().unwrap() = fresh.clone();
        Ok(fresh.access)
    }

    /// Универсальный запрос с обновлением токена, ожиданием при лимитах
    /// (429) и повторами при временных ошибках сервера.
    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
        device: Option<&str>,
    ) -> Result<Option<serde_json::Value>, String> {
        let mut refreshed = false;
        let mut throttled = 0u32;
        let mut net_retries = 0u32;
        loop {
            let token = self.token(refreshed)?;
            let mut url = format!("https://api.spotify.com/v1{path}");
            if let Some(d) = device {
                url.push(if url.contains('?') { '&' } else { '?' });
                url.push_str("device_id=");
                url.push_str(&urlencoding::encode(d));
            }
            let mut rb = self.cl.request(method.clone(), &url).bearer_auth(&token);
            if let Some(b) = body {
                rb = rb.json(b);
            }
            let resp = match rb.send() {
                Ok(r) => r,
                Err(e) => {
                    // Сеть из России рвётся на ровном месте — пара повторов
                    // спасает от «красной плашки» на секундном сбое.
                    if net_retries < 2 {
                        net_retries += 1;
                        std::thread::sleep(Duration::from_millis(300 * net_retries as u64));
                        continue;
                    }
                    return Err(format!("Нет связи с api.spotify.com: {e}"));
                }
            };
            net_retries = 0;
            let status = resp.status();

            if status == reqwest::StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                continue;
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                let wait = resp
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(2);
                let text = resp.text().unwrap_or_default();
                // Дневная квота Spotify (QUOTA_EXCEEDED) не сбрасывается
                // секундами — повторять запрос бессмысленно, лучше сразу
                // сказать, когда всё заработает.
                if text.contains("QUOTA_EXCEEDED") || wait > 60 {
                    let left = if wait >= 3600 {
                        format!("≈{} ч", (wait + 1800) / 3600)
                    } else {
                        format!("≈{} мин", (wait / 60).max(1))
                    };
                    return Err(format!(
                        "Spotify исчерпал дневной лимит запросов (вернётся через {left}). \
                         Поиск, плейлисты и воспроизведение работают, «Любимые» подтянутся позже."
                    ));
                }
                if throttled < 8 {
                    throttled += 1;
                    eprintln!("[api] {status}, ждём {wait} с и повторяем");
                    std::thread::sleep(Duration::from_secs(wait.clamp(1, 15)));
                    continue;
                }
                return Err(format!("Spotify временно недоступен: {status}"));
            }
            if status == reqwest::StatusCode::NO_CONTENT {
                return Ok(None);
            }
            let text = resp.text().map_err(|e| e.to_string())?;
            if !status.is_success() {
                // Часть команд Spotify запрещает в отдельных режимах (например,
                // перемешивание во время DJ) — объясняем это по-человечески.
                if text.contains("Restriction violated") {
                    return Err(
                        "Spotify отклонил команду: трек или плейлист недоступен в твоём \
                         регионе (либо нужен Premium). Включи VPN или впиши прокси в \
                         %APPDATA%\\MoyPleer\\proxy.txt и перезапусти."
                            .into(),
                    );
                }
                if text.contains("unavailable in this country") {
                    return Err(
                        "Spotify не работает из этой страны. Включи VPN или впиши прокси \
                         в файл %APPDATA%\\MoyPleer\\proxy.txt (или в SPOTYLITE_PROXY) и перезапусти."
                            .into(),
                    );
                }
                if text.contains("NO_ACTIVE_DEVICE") {
                    return Err(
                        "Spotify не видит активное устройство — нажми «Играть» ещё раз.".into(),
                    );
                }
                return Err(format!("Spotify API {}: {}", status.as_u16(), text.trim()));
            }
            if text.trim().is_empty() {
                return Ok(None);
            }
            // Некоторые команды (добавление в очередь) отвечают простым
            // текстом — например, идентификатором очереди, а не JSON.
            let trimmed = text.trim_start();
            if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
                return Ok(None);
            }
            return serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| format!("Некорректный ответ Spotify: {e}"));
        }
    }

    fn get(&self, path: &str) -> Result<serde_json::Value, String> {
        self.request(reqwest::Method::GET, path, None, None)?
            .ok_or_else(|| format!("Пустой ответ Spotify на {path}"))
    }

    /// Публичные метаданные страницы Spotify (oEmbed): имя и обложка
    /// плейлиста. Работает без токена и без прокси, даже из России.
    fn oembed(&self, url: &str) -> Option<serde_json::Value> {
        let resp = self.cl.get(url).send().ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json().ok()
    }

    fn get_all_items(
        &self,
        path: &str,
        limit: u32,
        max: u32,
    ) -> Result<Vec<serde_json::Value>, String> {
        let mut out = Vec::new();
        let mut offset = 0u32;
        loop {
            let v = self.get(&format!("{path}?limit={limit}&offset={offset}"))?;
            let items = v
                .get("items")
                .and_then(|i| i.as_array())
                .cloned()
                .unwrap_or_default();
            let n = items.len() as u32;
            out.extend(items);
            offset += n;
            if n == 0 || n < limit || offset >= max {
                break;
            }
        }
        Ok(out)
    }

    fn put_or_delete(&self, path: &str, put: bool) -> Result<(), String> {
        let body = if put {
            Some(serde_json::json!({}))
        } else {
            None
        };
        self.request(
            if put {
                reqwest::Method::PUT
            } else {
                reqwest::Method::DELETE
            },
            path,
            body.as_ref(),
            None,
        )
        .map(|_| ())
    }

    /// Подбирает «похожий» трек: сначала по жанру исполнителя, а если жанра
    /// нет — другие треки этого же исполнителя. Уже сыгранное исключаем,
    /// чтобы умное перемешивание не повторялось.
    fn similar(
        &self,
        artist: &str,
        current: &str,
        heard: &[String],
    ) -> Result<Option<Track>, String> {
        let name = urlencoding::encode(artist).to_string();
        let mut genre: Option<String> = None;

        if let Ok(v) = self.get(&format!("/search?q={name}&type=artist&limit=1")) {
            let found = v
                .get("artists")
                .and_then(|a| a.get("items"))
                .and_then(|i| i.as_array())
                .and_then(|i| i.first());
            if let Some(a) = found {
                // Ищем жанр только у того же исполнителя, иначе легко попасть
                // на одноимённую группу совсем другого жанра.
                let same = a
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.to_lowercase() == artist.to_lowercase())
                    .unwrap_or(false);
                if same {
                    if let Some(id) = a.get("id").and_then(|x| x.as_str()) {
                        if let Ok(full) = self.get(&format!("/artists/{id}")) {
                            genre = full
                                .get("genres")
                                .and_then(|g| g.as_array())
                                .and_then(|g| g.first())
                                .and_then(|g| g.as_str())
                                .map(String::from);
                        }
                    }
                }
            }
        }

        let mut out: Vec<Track> = Vec::new();
        if let Some(g) = &genre {
            let q = urlencoding::encode(&format!("genre:\"{g}\"")).to_string();
            if let Ok(v) = self.get(&format!("/search?q={q}&type=track&limit=10")) {
                out.extend(tracks_from_items(
                    v.get("tracks").unwrap_or(&serde_json::Value::Null),
                ));
            }
        }
        if out.is_empty() {
            let q = urlencoding::encode(&format!("artist:\"{artist}\"")).to_string();
            if let Ok(v) = self.get(&format!("/search?q={q}&type=track&limit=10")) {
                out.extend(tracks_from_items(
                    v.get("tracks").unwrap_or(&serde_json::Value::Null),
                ));
            }
        }

        out.retain(|t| !t.uri.is_empty() && t.uri != current && !heard.contains(&t.uri));
        if out.is_empty() {
            return Ok(None);
        }
        Ok(Some(out[rand_index(out.len())].clone()))
    }

    /// Страница исполнителя: шапка, популярные треки и релизы.
    /// Треки релизов здесь не запрашиваются — только при открытии релиза.
    fn artist_page(&self, id: &str, name: &str) -> Artist {
        // У старых треков из кэша есть id только первого исполнителя.
        // Для остальных ищем того же артиста в кэше страниц, а затем в Spotify.
        let mut resolved = id.to_string();
        let mut cached_any: Option<Artist> = None;
        if resolved.is_empty() && !name.trim().is_empty() {
            if let Some((age, a)) = find_cached_artist(name) {
                if !a.id.is_empty() {
                    resolved = a.id.clone();
                }
                if age < 24 * 3600 {
                    eprintln!("[cache] исполнитель {name} (по имени, {age} с)");
                    return a;
                }
                cached_any = Some(a);
            }
        }
        if resolved.is_empty() && !name.trim().is_empty() {
            let q = urlencoding::encode(name.trim());
            if let Ok(v) = self.get(&format!("/search?q={q}&type=artist&limit=1")) {
                if let Some(a) = v
                    .pointer("/artists/items")
                    .and_then(|i| i.as_array())
                    .and_then(|a| a.first())
                {
                    let fid = a.get("id").and_then(|x| x.as_str()).unwrap_or("");
                    let fname = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
                    if !fid.is_empty() && fname.eq_ignore_ascii_case(name.trim()) {
                        resolved = fid.to_string();
                    }
                }
            }
        }
        let id = resolved.as_str();
        let key = format!("artist_{id}");
        if !id.is_empty() {
            if let Some((age, a)) = cache_load::<Artist>(&key) {
                if age < 24 * 3600 {
                    eprintln!("[cache] исполнитель {name} ({age} с)");
                    return a;
                }
            }
        }

        let mut a = Artist {
            id: id.to_string(),
            name: name.to_string(),
            ..Default::default()
        };
        if !id.is_empty() {
            match self.get(&format!("/artists/{id}")) {
                Ok(v) => {
                    a.online = true;
                    if let Some(n) = v.get("name").and_then(|x| x.as_str()) {
                        if !n.is_empty() {
                            a.name = n.to_string();
                        }
                    }
                    a.image = v
                        .get("images")
                        .and_then(|i| i.as_array())
                        .and_then(|i| i.get(1).or_else(|| i.first()))
                        .and_then(|x| x.get("url"))
                        .and_then(|u| u.as_str())
                        .map(String::from);
                    a.followers = v
                        .pointer("/followers/total")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    a.genres = v
                        .get("genres")
                        .and_then(|g| g.as_array())
                        .map(|g| {
                            g.iter()
                                .filter_map(|x| x.as_str())
                                .take(4)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default();
                }
                Err(e) => eprintln!("[artist] {name}: {e}"),
            }
        }

        if a.online {
            // Подписан ли пользователь на этого исполнителя (для кнопки).
            if let Ok(v) = self.get(&format!(
                "/me/following/contains?type=artist&ids={}",
                urlencoding::encode(id)
            )) {
                a.following = v
                    .as_array()
                    .and_then(|x| x.first())
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
            }
            // 1) Официальный топ исполнителя. Новым приложениям Spotify часто
            // отвечает 403 Forbidden — тогда берём популярные треки через поиск.
            if let Ok(v) = self.get(&format!("/artists/{id}/top-tracks")) {
                a.top = tracks_from_array(&v, "tracks")
                    .into_iter()
                    .take(10)
                    .collect();
            } else if let Ok(v) = self.get(&format!(
                "/search?q={}&type=track&limit=10",
                urlencoding::encode(&format!("artist:\"{}\"", a.name))
            )) {
                let mut scored: Vec<(u64, Track)> = v
                    .pointer("/tracks/items")
                    .and_then(|i| i.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|x| {
                                let t = track_from(x)?;
                                if !has_artist(&t, &a.name) {
                                    return None;
                                }
                                let pop = x.get("popularity").and_then(|p| p.as_u64()).unwrap_or(0);
                                Some((pop, t))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                scored.sort_by(|x, y| y.0.cmp(&x.0));
                a.top = scored.into_iter().take(10).map(|(_, t)| t).collect();
            }
            // Совсем нет данных — показываем треки этого исполнителя из «Любимых».
            if a.top.is_empty() {
                a.top = local_artist_tracks(&a.name).into_iter().take(10).collect();
            }

            // 2) Релизы. Лимит страницы у Spotify небольшой (10), поэтому
            // листаем страницы, пока не наберём 30 штук или они не кончатся.
            let mut albums: Vec<Album> = Vec::new();
            let mut offset = 0u32;
            let mut album_err: Option<String> = None;
            while offset < 30 {
                let path = format!(
                    "/artists/{id}/albums?include_groups=album,single&limit=10&offset={offset}"
                );
                match self.get(&path) {
                    Ok(v) => {
                        let items = v
                            .get("items")
                            .and_then(|i| i.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let n = items.len() as u32;
                        albums.extend(items.iter().filter_map(album_from));
                        let more = v.get("next").map(|x| !x.is_null()).unwrap_or(false);
                        if n == 0 || !more {
                            break;
                        }
                        offset += n;
                    }
                    Err(e) => {
                        album_err = Some(e);
                        break;
                    }
                }
            }
            if let Some(e) = album_err {
                if albums.is_empty() {
                    eprintln!("[artist] релизы {name}: {e}");
                    // Всегда можно показать релизы, найденные в «Любимых».
                    albums = local_albums(&local_artist_tracks(&a.name));
                }
            }
            // Переиздания и делюксы не должны занимать всю сетку.
            let mut seen = std::collections::HashSet::new();
            albums.retain(|al| seen.insert(al.name.to_lowercase()));
            a.albums = albums;
            cache_save(&key, &a);
        } else {
            // Spotify недоступен из региона — показываем то, что есть в
            // библиотеке, чтобы страница не была пустой.
            a = cached_any.unwrap_or_else(|| local_artist(id, name));
        }
        a
    }

    /// Только фото исполнителя — для фона витрин, когда в настройках
    /// выбран «Исполнитель». Страницу целиком не грузим.
    fn artist_image_url(&self, id: &str, name: &str) -> Option<String> {
        let name = name.trim();
        let mut resolved = id.trim().to_string();
        if !resolved.is_empty() {
            if let Some((_, a)) = cache_load::<Artist>(&format!("artist_{resolved}")) {
                if let Some(u) = a.image.filter(|u| !u.is_empty()) {
                    return Some(u);
                }
            }
        }
        if resolved.is_empty() && !name.is_empty() {
            if let Some((_, a)) = find_cached_artist(name) {
                if let Some(u) = a.image.clone().filter(|u| !u.is_empty()) {
                    return Some(u);
                }
                if !a.id.is_empty() {
                    resolved = a.id;
                }
            }
        }
        if resolved.is_empty() && !name.is_empty() {
            let q = urlencoding::encode(name);
            if let Ok(v) = self.get(&format!("/search?q={q}&type=artist&limit=1")) {
                if let Some(a) = v
                    .pointer("/artists/items")
                    .and_then(|i| i.as_array())
                    .and_then(|a| a.first())
                {
                    let fid = a.get("id").and_then(|x| x.as_str()).unwrap_or("");
                    let fname = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
                    if !fid.is_empty() && fname.eq_ignore_ascii_case(name) {
                        resolved = fid.to_string();
                        if let Some(u) = pick_image_url(a.get("images")) {
                            return Some(u);
                        }
                    }
                }
            }
        }
        if !resolved.is_empty() {
            if let Ok(v) = self.get(&format!("/artists/{resolved}")) {
                if let Some(u) = pick_image_url(v.get("images")) {
                    return Some(u);
                }
            }
        }
        None
    }

    /// Треки релиза. Вызывается только после того, как пользователь открыл
    /// альбом/сингл. Пустой id — локальный релиз из «Любимых».
    fn album_tracks(&self, id: &str, name: &str, artist: &str) -> Vec<Track> {
        if id.is_empty() {
            return local_album_tracks(name, artist);
        }
        let key = format!("album_{id}");
        if let Some((age, list)) = cache_load::<Vec<Track>>(&key) {
            if age < 24 * 3600 {
                eprintln!("[cache] релиз {name} ({age} с)");
                return list;
            }
        }

        let info = self.get(&format!("/albums/{id}")).ok();
        let mut list: Vec<Track> = match self
            .get_all_items(&format!("/albums/{id}/tracks"), 50, 300)
        {
            Ok(items) => items.iter().filter_map(track_from).collect(),
            Err(e) => {
                eprintln!("[album] {name}: {e}");
                Vec::new()
            }
        };
        // /albums/{id}/tracks не отдаёт альбом и обложку — подставляем их
        // из самого релиза, иначе в списке не будет картинок и года.
        if let Some(v) = &info {
            let alname = v
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or(name)
                .to_string();
            let img = v
                .get("images")
                .and_then(|i| i.as_array())
                .and_then(|i| i.get(1).or_else(|| i.first()))
                .and_then(|x| x.get("url"))
                .and_then(|u| u.as_str())
                .map(String::from);
            let year = v
                .get("release_date")
                .and_then(|d| d.as_str())
                .and_then(|d| d.get(..4))
                .and_then(|y| y.parse::<u16>().ok());
            for t in &mut list {
                t.album = alname.clone();
                t.image = img.clone();
                t.image_big = img.clone();
                t.release_year = year;
            }
        }
        if !list.is_empty() {
            cache_save(&key, &list);
        }
        list
    }
}

/// Небольшой «случайный» выбор без внешних зависимостей.
fn rand_index(len: usize) -> usize {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos ^ 0x9e37_79b9_7f4a_7c15;
    x ^= x >> 31;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    (x as usize) % len.max(1)
}

/// Берёт среднюю по размеру картинку из массива Spotify `images` (или первую).
fn pick_image_url(images: Option<&serde_json::Value>) -> Option<String> {
    images
        .and_then(|i| i.as_array())
        .and_then(|i| i.get(1).or_else(|| i.first()))
        .and_then(|x| x.get("url"))
        .and_then(|u| u.as_str())
        .filter(|u| !u.is_empty())
        .map(String::from)
}

/// Ищет исполнителя в закэшированных страницах `artist_*.json` по имени —
/// для вторых/третьих артистов из старых треков, где id не сохранился.
fn find_cached_artist(name: &str) -> Option<(u64, Artist)> {
    let want = norm_key(name);
    if want.is_empty() {
        return None;
    }
    let dir = cache_path("artist_x").parent()?.to_path_buf();
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(u64, Artist)> = None;
    for ent in rd.flatten() {
        let fname = ent.file_name().to_string_lossy().to_string();
        let Some(rest) = fname
            .strip_prefix("artist_")
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        let Some((age, a)) = cache_load::<Artist>(&format!("artist_{rest}")) else {
            continue;
        };
        if norm_key(&a.name) != want {
            continue;
        }
        if best.as_ref().map(|(ba, _)| age < *ba).unwrap_or(true) {
            best = Some((age, a));
        }
    }
    best
}

/// Нормализует название для сравнения (регистр, пунктуация, пробелы).
fn norm_key(s: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            space = false;
        } else if !out.is_empty() && !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_string()
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((y + if m <= 2 { 1 } else { 0 }) as i32, m as u32, d as u32)
}

fn current_year() -> u16 {
    let days = (now_secs() / 86_400) as i64;
    civil_from_days(days).0 as u16
}

fn date_days_ago(days_ago: u64) -> String {
    let days = (now_secs() / 86_400).saturating_sub(days_ago) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn deezer_kind(t: &str) -> &'static str {
    match t {
        "single" => "Сингл",
        "ep" => "EP",
        "compile" => "Сборник",
        "album" => "Альбом",
        _ => "",
    }
}

fn deezer_get(cl: &reqwest::blocking::Client, url: &str) -> Option<serde_json::Value> {
    let resp = cl
        .get(url)
        .timeout(Duration::from_secs(8))
        .header("User-Agent", "MoyPleer/1.0 (https://github.com/Tynfolz)")
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    resp.json::<serde_json::Value>().ok()
}

/// Вид релиза и дата выхода по Deezer (Spotify Web API из России недоступен).
/// Возвращает («Альбом»/«Сингл»/«EP»/«Сборник», `YYYY-MM-DD` или пусто).
fn deezer_meta(
    cl: &reqwest::blocking::Client,
    artist: &str,
    title: &str,
) -> Option<(String, String)> {
    let query = format!("{artist} {title}");
    let q = urlencoding::encode(&query);
    let v = deezer_get(
        cl,
        &format!("https://api.deezer.com/search/album?q={q}&limit=8"),
    )?;
    let want_t = norm_key(title);
    let want_a = norm_key(artist);
    let mut pick: Option<(u64, String)> = None;
    let mut fallback: Option<(u64, String)> = None;
    if let Some(items) = v.get("data").and_then(|d| d.as_array()) {
        for it in items {
            let t = it.get("title").and_then(|x| x.as_str()).unwrap_or("");
            if norm_key(t) != want_t {
                continue;
            }
            let a = it
                .pointer("/artist/name")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            let id = it.get("id").and_then(|x| x.as_u64()).unwrap_or(0);
            if id == 0 {
                continue;
            }
            let rk = it
                .get("record_type")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if norm_key(a) == want_a {
                pick = Some((id, rk));
                break;
            }
            if fallback.is_none() {
                fallback = Some((id, rk));
            }
        }
    }
    let (id, search_kind) = pick.or(fallback)?;
    let detail = deezer_get(cl, &format!("https://api.deezer.com/album/{id}"));
    let (kind, date) = match detail {
        Some(d) => (
            deezer_kind(d.get("record_type").and_then(|x| x.as_str()).unwrap_or(""))
                .to_string(),
            d.get("release_date")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
        ),
        None => (deezer_kind(&search_kind).to_string(), String::new()),
    };
    if kind.is_empty() {
        return None;
    }
    Some((kind, date))
}

/// Собирает новые релизы (альбомы, синглы, EP) текущего года: то, что уже
/// есть в «Любимых» и в кэше страниц исполнителей, плюс вид/дата из Deezer.
fn build_new_releases(cl: &reqwest::blocking::Client) -> Vec<NewRelease> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    struct Cand {
        rel: NewRelease,
        count: u32,
    }

    let now_year = current_year();
    let cutoff = date_days_ago(365);
    let mut cands: Vec<Cand> = Vec::new();
    let mut keys: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    // 1) Релизы текущего года, треки которых есть в «Любимых».
    if let Some((_, liked)) = cache_load::<Vec<Track>>("liked") {
        for t in liked {
            let Some(y) = t.release_year else { continue };
            if y < now_year || t.album.trim().is_empty() {
                continue;
            }
            let arts = t.artist_list();
            let primary = arts
                .first()
                .map(|(n, _)| n.clone())
                .unwrap_or_else(|| t.artists.clone());
            if primary.trim().is_empty() {
                continue;
            }
            let pid = arts
                .first()
                .map(|(_, id)| id.clone())
                .unwrap_or_default();
            let key = format!("{}|{}", norm_key(&t.album), norm_key(&primary));
            if let Some(&i) = keys.get(&key) {
                let c = &mut cands[i];
                c.count += 1;
                if c.rel.album_id.is_empty() {
                    c.rel.album_id = t.album_id.clone().unwrap_or_default();
                }
                if c.rel.artist_id.is_empty() {
                    c.rel.artist_id = pid;
                }
                if c.rel.image.is_none() {
                    c.rel.image = t.image_big.clone().or_else(|| t.image.clone());
                }
            } else {
                keys.insert(key, cands.len());
                cands.push(Cand {
                    rel: NewRelease {
                        name: t.album.clone(),
                        artist: primary.clone(),
                        artist_id: pid,
                        artists: if t.artists.is_empty() {
                            primary
                        } else {
                            t.artists.clone()
                        },
                        album_id: t.album_id.clone().unwrap_or_default(),
                        image: t.image_big.clone().or_else(|| t.image.clone()),
                        kind: String::new(),
                        date: format!("{y}"),
                        year: Some(y),
                    },
                    count: 1,
                });
            }
        }
    }

    // 2) Релизы из закэшированных страниц исполнителей (там есть id Spotify).
    if let Some(dir) = cache_path("new_releases").parent().map(|p| p.to_path_buf()) {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let fname = ent.file_name().to_string_lossy().to_string();
                let Some(rest) = fname
                    .strip_prefix("artist_")
                    .and_then(|s| s.strip_suffix(".json"))
                else {
                    continue;
                };
                let Some((_, a)) = cache_load::<Artist>(&format!("artist_{rest}")) else {
                    continue;
                };
                if a.name.trim().is_empty() {
                    continue;
                }
                for al in a.albums {
                    let Some(y) = al.year else { continue };
                    if y < now_year || al.name.trim().is_empty() {
                        continue;
                    }
                    let key = format!("{}|{}", norm_key(&al.name), norm_key(&a.name));
                    if let Some(&i) = keys.get(&key) {
                        let c = &mut cands[i];
                        if !al.id.is_empty() {
                            c.rel.album_id = al.id.clone();
                        }
                        if !al.kind.is_empty() {
                            c.rel.kind = al.kind.clone();
                        }
                        if c.rel.image.is_none() {
                            c.rel.image = al.image.clone();
                        }
                        if c.rel.artist_id.is_empty() {
                            c.rel.artist_id = a.id.clone();
                        }
                        c.rel.year = Some(y);
                    } else {
                        keys.insert(key, cands.len());
                        cands.push(Cand {
                            rel: NewRelease {
                                name: al.name.clone(),
                                artist: a.name.clone(),
                                artist_id: a.id.clone(),
                                artists: a.name.clone(),
                                album_id: al.id.clone(),
                                image: al.image.clone(),
                                kind: al.kind.clone(),
                                date: format!("{y}"),
                                year: Some(y),
                            },
                            count: al.total.max(1),
                        });
                    }
                }
            }
        }
    }

    // Сначала альбомы года, затем синглы; слишком длинный хвост не тянем.
    cands.sort_by(|a, b| {
        b.rel
            .year
            .cmp(&a.rel.year)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.rel.name.cmp(&b.rel.name))
    });
    cands.truncate(120);

    // Вид и точная дата выхода — из Deezer (несколько потоков, чтобы быстро).
    let metas: Vec<StdMutex<Option<(String, String)>>> = (0..cands.len())
        .map(|_| StdMutex::new(None))
        .collect();
    {
        let next = AtomicUsize::new(0);
        let threads = cands.len().clamp(1, 6);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let cl = cl.clone();
                let metas = &metas;
                let cands_ref = &cands;
                let next = &next;
                scope.spawn(move || loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= cands_ref.len() {
                        break;
                    }
                    let r = &cands_ref[i].rel;
                    if let Some(m) = deezer_meta(&cl, &r.artist, &r.name) {
                        if let Ok(mut slot) = metas[i].lock() {
                            *slot = Some(m);
                        }
                    }
                });
            }
        });
    }

    let mut out: Vec<NewRelease> = Vec::new();
    for (i, c) in cands.into_iter().enumerate() {
        let mut r = c.rel;
        let meta = metas[i].lock().ok().and_then(|g| g.clone());
        if let Some((kind, date)) = meta {
            if !kind.is_empty() {
                r.kind = kind;
            }
            if date.len() >= 10 && date.as_str() >= cutoff.as_str() {
                r.date = date;
            }
        }
        if r.kind.is_empty() {
            r.kind = if c.count <= 2 {
                "Сингл".to_string()
            } else {
                "Альбом".to_string()
            };
        }
        if r.kind == "Сборник" {
            continue;
        }
        // Если точной даты нет, оставляем только релизы текущего года.
        if r.date.len() == 4 && r.date.as_str() < format!("{now_year}").as_str() {
            continue;
        }
        if r.date.len() >= 10 && r.date.as_str() < cutoff.as_str() {
            continue;
        }
        out.push(r);
    }
    out.sort_by(|a, b| {
        b.date
            .cmp(&a.date)
            .then_with(|| b.album_id.is_empty().cmp(&a.album_id.is_empty()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    // Один и тот же релиз мог прийти от разных исполнителей (саундтреки,
    // сборники) — оставляем одну карточку на название и месяц выхода.
    let mut seen_rel: std::collections::HashSet<String> = std::collections::HashSet::new();
    out.retain(|r| {
        let month = if r.date.len() >= 7 {
            &r.date[..7]
        } else {
            r.date.as_str()
        };
        seen_rel.insert(format!("{}|{}", norm_key(&r.name), month))
    });
    out.truncate(60);
    out
}

/// Новые релизы из дискового кэша — чтобы меню звоночка открывалось сразу.
pub fn cached_new_releases() -> Vec<NewRelease> {
    cache_load::<Vec<NewRelease>>("new_releases")
        .map(|(_, l)| l)
        .unwrap_or_default()
}

pub fn spawn(
    tokens: Arc<Mutex<Tokens>>,
    rx: Receiver<Req>,
    tx: Sender<Evt>,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let api = Api {
            cl: crate::net::client(Duration::from_secs(25)),
            tokens,
        };
        while let Ok(req) = rx.recv() {
            let evt: Option<Evt> = match req {
                Req::Search(q) => {
                    // Ищем по всему каталогу Spotify, а не только в своей
                    // библиотеке. Берём несколько страниц — так находятся и
                    // малоизвестные треки, а не только первые 50.
                    let enc = urlencoding::encode(&q).to_string();
                    let mut out: Vec<Track> = Vec::new();
                    let mut offset = 0u32;
                    let mut err: Option<String> = None;
                    // С 2026 поиск Spotify принимает limit не больше 10,
                    // поэтому листаем страницами до 100 лучших результатов.
                    const PAGE: u32 = 10;
                    const MAX_RESULTS: u32 = 100;
                    loop {
                        let path = format!(
                            "/search?q={enc}&type=track&limit={PAGE}&offset={offset}"
                        );
                        let v = match api.get(&path) {
                            Ok(v) => v,
                            Err(e) => {
                                err = Some(e);
                                break;
                            }
                        };
                        let page = v.get("tracks").cloned().unwrap_or_default();
                        let n = page
                            .get("items")
                            .and_then(|i| i.as_array())
                            .map(|i| i.len())
                            .unwrap_or(0) as u32;
                        out.extend(tracks_from_items(&page));
                        offset += n;
                        if n < PAGE || offset >= MAX_RESULTS {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(70));
                    }
                    if out.is_empty() {
                        eprintln!("[search] «{q}»: ничего не найдено");
                        if let Some(e) = err {
                            Some(Evt::Error(e))
                        } else {
                            Some(Evt::Search(q, Vec::new()))
                        }
                    } else {
                        eprintln!("[search] «{q}»: {} треков", out.len());
                        Some(Evt::Search(q, out))
                    }
                }
                Req::Playlists => {
                    // Свежий кэш — вообще без запроса к Spotify.
                    if let Some((age, list)) = cache_load::<Vec<Playlist>>("playlists") {
                        if age < 12 * 3600 {
                            eprintln!("[cache] плейлисты ({} шт., {age} с)", list.len());
                            if tx.send(Evt::Playlists(list)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                    match api.get_all_items("/me/playlists", 50, 500) {
                        Ok(items) => {
                            let list: Vec<Playlist> = items
                                .iter()
                                .filter_map(|p| {
                                    let id = p.get("id")?.as_str()?.to_string();
                                    let image = p
                                        .get("images")
                                        .and_then(|i| i.as_array())
                                        .and_then(|i| i.get(1).or_else(|| i.first()))
                                        .and_then(|x| x.get("url"))
                                        .and_then(|u| u.as_str())
                                        .map(String::from);
                                    Some(Playlist {
                                        id,
                                        name: p
                                            .get("name")
                                            .and_then(|n| n.as_str())
                                            .unwrap_or("Плейлист")
                                            .to_string(),
                                        image,
                                        total: p
                                            .get("tracks")
                                            .or_else(|| p.get("items"))
                                            .and_then(|t| t.get("total"))
                                            .and_then(|t| t.as_u64())
                                            .unwrap_or(0) as u32,
                                        description: p
                                            .get("description")
                                            .and_then(|d| d.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                    })
                                })
                                .collect();
                            cache_save("playlists", &list);
                            Some(Evt::Playlists(list))
                        }
                        Err(e) => {
                            eprintln!("[api] плейлисты: {e}");
                            match cache_load::<Vec<Playlist>>("playlists") {
                                Some((_, list)) => Some(Evt::Playlists(list)),
                                None => Some(Evt::Error(e)),
                            }
                        }
                    }
                }
                Req::HomeSections(links) => {
                    if let Some((age, list)) = cache_load::<Vec<HomeSection>>("home5") {
                        if age < 12 * 3600 && years_match(&list, &links) {
                            eprintln!(
                                "[cache] подборки главной ({} разд., {age} с)",
                                list.len()
                            );
                            if tx.send(Evt::HomeSections(list)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                    // Spotify закрыл редакционные подборки в этом регионе —
                    // собираем свои из «Любимых треков».
                    let mut out: Vec<HomeSection> = Vec::new();
                    let liked_cache = cache_load::<Vec<Track>>("liked");

                    // «Плейлисты дня»: карточки из API (треки подтянет Soloist).
                    let mut daily: Vec<HomeItem> = Vec::new();
                    for id in HOME_DAILY {
                        match api.get(&format!("/playlists/{id}")) {
                            Ok(v) => {
                                if let Some(mut pl) = playlist_from(&v) {
                                    pl.name = localize_playlist_name(&pl.name);
                                    daily.push(HomeItem {
                                        pl,
                                        tracks: Vec::new(),
                                    });
                                }
                            }
                            Err(e) => eprintln!("[api] подборка {id}: {e}"),
                        }
                        // не долбим Spotify пачкой запросов
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    if daily.is_empty() {
                        // Каталог недоступен — делаем свои миксы из любимых.
                        if let Some((_, liked)) = &liked_cache {
                            let day = day_seed();
                            daily = (1..=6)
                                .filter_map(|n| local_mix(day, n, &liked, 40))
                                .collect();
                        }
                    }
                    if !daily.is_empty() {
                        out.push(HomeSection {
                            title: "Плейлисты дня".to_string(),
                            items: daily,
                        });
                    }

                    // «Плейлисты года»: ссылки из настроек → Wrapped из
                    // медиатеки → локальная подборка из любимых.
                    let years = build_year_items(
                        &api,
                        &links,
                        liked_cache.as_ref().map(|(_, l)| l.as_slice()),
                    );
                    if !years.is_empty() {
                        out.push(HomeSection {
                            title: "Плейлисты года".to_string(),
                            items: years,
                        });
                    }

                    if out.is_empty() {
                        // Совсем ничего не вышло — показываем прошлый ответ.
                        match cache_load::<Vec<HomeSection>>("home5") {
                            Some((_, old)) => Some(Evt::HomeSections(old)),
                            None => None,
                        }
                    } else {
                        cache_save("home5", &out);
                        Some(Evt::HomeSections(out))
                    }
                }
                Req::YearPlaylists(links) => {
                    // Пересобираем только «Плейлисты года», не трогая миксы дня.
                    let mut sections = cache_load::<Vec<HomeSection>>("home5")
                        .map(|(_, s)| s)
                        .unwrap_or_default();
                    sections.retain(|s| s.title != "Плейлисты года");
                    let liked = cache_load::<Vec<Track>>("liked");
                    let years = build_year_items(
                        &api,
                        &links,
                        liked.as_ref().map(|(_, l)| l.as_slice()),
                    );
                    if !years.is_empty() {
                        sections.push(HomeSection {
                            title: "Плейлисты года".to_string(),
                            items: years,
                        });
                    }
                    cache_save("home5", &sections);
                    if tx.send(Evt::HomeSections(sections)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    None
                }
                Req::RealDaily(device) => {
                    // Не трогаем воспроизведение, если настоящие подборки уже есть.
                    // Признак «есть» — у ежедневных миксов уже лежат треки
                    // (карточки из API приходят без них).
                    let has_tracks = cache_load::<Vec<HomeSection>>("home5")
                        .map(|(_, l)| {
                            l.iter().any(|s| {
                                s.title == "Плейлисты дня"
                                    && s.items.iter().any(|i| {
                                        // Локальные миксы — ещё не настоящие Daily Mix.
                                        !i.pl.id.starts_with("local:")
                                            && !i.tracks.is_empty()
                                    })
                            })
                        })
                        .unwrap_or(false);
                    if has_tracks {
                        None
                    } else {
                        let items = harvest_daily(&api, &device);
                        if items.is_empty() {
                            None
                        } else {
                            let mut out = vec![HomeSection {
                                title: "Плейлисты дня".to_string(),
                                items,
                            }];
                            if let Some((_, old)) = cache_load::<Vec<HomeSection>>("home5") {
                                for sec in old {
                                    if sec.title != "Плейлисты дня" {
                                        out.push(sec);
                                    }
                                }
                            }
                            cache_save("home5", &out);
                            Some(Evt::HomeSections(out))
                        }
                    }
                }
                Req::PlaylistTracks(id) => {
                    if let Some((age, list)) = cache_load::<Vec<Track>>(&format!("pl_{id}")) {
                        if age < 24 * 3600 {
                            eprintln!("[cache] плейлист {id} ({} треков, {age} с)", list.len());
                            if tx.send(Evt::Tracks(list)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                    // С 2026 Spotify отдаёт треки плейлиста только по /items,
                    // старый /tracks отвечает 403.
                    match api.get_all_items(&format!("/playlists/{id}/items"), 100, 2000) {
                        Ok(items) => {
                            let list: Vec<Track> = items
                                .iter()
                                .filter_map(|it| it.get("item").or_else(|| it.get("track")).or(Some(it)))
                                .filter_map(track_from)
                                .collect();
                            cache_save(&format!("pl_{id}"), &list);
                            Some(Evt::Tracks(list))
                        }
                        Err(e) => {
                            eprintln!("[api] плейлист {id}: {e}");
                            match cache_load::<Vec<Track>>(&format!("pl_{id}")) {
                                Some((_, list)) => Some(Evt::Tracks(list)),
                                None => {
                                    // Web API из России содержимое плейлистов
                                    // не отдаёт — берём его у плеера Soloist.
                                    let list = harvest_playlist(&api, &id);
                                    if list.is_empty() {
                                        Some(Evt::Error(e))
                                    } else {
                                        eprintln!("[year] {id}: {} треков", list.len());
                                        cache_save(&format!("pl_{id}"), &list);
                                        Some(Evt::Tracks(list))
                                    }
                                }
                            }
                        }
                    }
                }
                Req::Artist { id, name } => {
                    let a = api.artist_page(&id, &name);
                    eprintln!(
                        "[artist] {} (online={}, треков {}, релизов {})",
                        a.name,
                        a.online,
                        a.top.len(),
                        a.albums.len()
                    );
                    Some(Evt::Artist(a))
                }
                Req::Album { id, name, artist } => {
                    let list = api.album_tracks(&id, &name, &artist);
                    eprintln!("[album] {} — {} треков", name, list.len());
                    Some(Evt::AlbumTracks(id, list))
                }
                Req::Liked => {
                    if let Some((age, list)) = cache_load::<Vec<Track>>("liked") {
                        if age < 6 * 3600 {
                            eprintln!("[cache] любимые ({} треков, {age} с)", list.len());
                            if tx.send(Evt::LikedPage(list, true)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                    let mut all: Vec<Track> = Vec::new();
                    // Грузим порциями, чтобы интерфейс не ждал все 3000+ треков.
                    // Если /me/tracks упёрся в дневную квоту — берём те же треки
                    // из скрытого плейлиста «Любимых».
                    let mut offset = 0u32;
                    let mut err: Option<String> = None;
                    let mut via_playlist = false;
                    loop {
                        let limit = if via_playlist { 100u32 } else { 50u32 };
                        let path = if via_playlist {
                            format!("{LIKED_PLAYLIST}?limit={limit}&offset={offset}")
                        } else {
                            format!("/me/tracks?limit={limit}&offset={offset}")
                        };
                        let v = match api.get(&path) {
                            Ok(v) => v,
                            Err(e) => {
                                // Переключаемся, только пока ничего не отдали:
                                // иначе в списке появятся дубликаты.
                                if !via_playlist && offset == 0 {
                                    eprintln!("[api] /me/tracks недоступен, берём плейлист «Любимых»");
                                    via_playlist = true;
                                    continue;
                                }
                                err = Some(e);
                                break;
                            }
                        };
                        let items = v
                            .get("items")
                            .and_then(|i| i.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let n = items.len() as u32;
                        let done = n < limit || offset + n >= 10_000;
                        let list: Vec<Track> = items
                            .iter()
                            .filter_map(|it| it.get("item").or_else(|| it.get("track")).or(Some(it)))
                            .filter_map(track_from)
                            .collect();
                        all.extend(list.iter().cloned());
                        if tx.send(Evt::LikedPage(list, done)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                        if done {
                            break;
                        }
                        offset += n;
                        // небольшая пауза между страницами — бережём лимит Spotify
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    if let Some(e) = err {
                        // Сеть/регион подвели — отдаём то, что уже качали раньше.
                        match cache_load::<Vec<Track>>("liked") {
                            Some((age, old)) if !old.is_empty() => {
                                eprintln!(
                                    "[cache] любимые по-старому ({} треков, {age} с)",
                                    old.len()
                                );
                                if tx.send(Evt::LikedPage(old, true)).is_err() {
                                    return;
                                }
                                ctx.request_repaint();
                                // Список есть — баннер с ошибкой только мешает.
                                None
                            }
                            _ => Some(Evt::Error(e)),
                        }
                    } else {
                        if !all.is_empty() {
                            cache_save("liked", &all);
                        }
                        None
                    }
                }
                Req::Profile => {
                    if let Some((age, p)) = cache_load::<Profile>("profile") {
                        if age < 7 * 24 * 3600 {
                            if tx.send(Evt::Profile(p)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                    match api.get("/me") {
                        Ok(v) => {
                            let p = Profile {
                                id: v
                                    .get("id")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                name: v
                                    .get("display_name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or("Слушатель")
                                    .to_string(),
                                image: v
                                    .get("images")
                                    .and_then(|i| i.as_array())
                                    .and_then(|i| i.first())
                                    .and_then(|x| x.get("url"))
                                    .and_then(|u| u.as_str())
                                    .map(String::from),
                            };
                            cache_save("profile", &p);
                            Some(Evt::Profile(p))
                        }
                        Err(e) => {
                            // /me часто отвечает 429 — это не повод показывать
                            // ошибку, если профиль уже был загружен раньше.
                            eprintln!("[api] профиль: {e}");
                            match cache_load::<Profile>("profile") {
                                Some((_, p)) => Some(Evt::Profile(p)),
                                // Профиль нужен только для id (контекст
                                // «Любимых») — без него плеер работает, поэтому
                                // 429 на /me не показываем как ошибку.
                                None => None,
                            }
                        }
                    }
                }
                Req::Image(url) => match fetch_image(&api.cl, &url) {
                    Ok(b) => Some(Evt::Image(url, b)),
                    Err(e) => Some(Evt::Error(format!("Картинка: {e}"))),
                },
                Req::ArtistImage { key, id, name } => {
                    let url = api.artist_image_url(&id, &name);
                    Some(Evt::ArtistImage { key, url })
                }
                Req::ToggleLike(id, like) => {
                    // С 2026 старый /me/tracks отвечает 403 — сохраняем трек
                    // в библиотеку через актуальный /me/library.
                    // Сюда может прийти как чистый id, так и полный uri.
                    let bare = id.strip_prefix("spotify:track:").unwrap_or(&id);
                    let uri = format!("spotify:track:{bare}");
                    let path = format!("/me/library?uris={}", urlencoding::encode(&uri));
                    let done = id.clone();
                    api.put_or_delete(&path, like)
                        .map(|_| Some(Evt::Likes(vec![(done, like)])))
                        .unwrap_or_else(|e| Some(Evt::Error(e)))
                }
                Req::QueueTrack { track, device } => {
                    let path = format!(
                        "/me/player/queue?uri={}",
                        urlencoding::encode(&track.uri)
                    );
                    match api.request(
                        reqwest::Method::POST,
                        &path,
                        Some(&serde_json::json!({})),
                        Some(&device),
                    ) {
                        Ok(_) => {
                            eprintln!("[queue] в очередь: {} — {}", track.name, track.artists);
                            Some(Evt::Queued(track))
                        }
                        Err(e) => Some(Evt::Error(e)),
                    }
                }
                Req::AddToPlaylist {
                    playlist_id,
                    playlist_name,
                    uri,
                } => {
                    let path = format!(
                        "/playlists/{}/items",
                        urlencoding::encode(&playlist_id)
                    );
                    let body = serde_json::json!({ "uris": [uri] });
                    match api.request(reqwest::Method::POST, &path, Some(&body), None) {
                        Ok(_) => {
                            eprintln!("[playlist] добавлен трек в «{playlist_name}»");
                            Some(Evt::Toast(format!("Добавлено в «{playlist_name}»")))
                        }
                        Err(e) => {
                            let msg = if e.contains("Insufficient client scope")
                                || e.to_lowercase().contains("scope")
                            {
                                "Spotify не разрешил изменить плейлист: аккаунт подключён \
                                 без нужного права. Открой Настройки → Аккаунт → \
                                 «Переподключить Spotify» и войди заново."
                                    .to_string()
                            } else {
                                e
                            };
                            Some(Evt::Error(msg))
                        }
                    }
                }
                Req::RemoveFromPlaylist {
                    playlist_id,
                    playlist_name,
                    uri,
                } => {
                    // С 2026 удаление идёт через /items с телом {"items":[{"uri"}]};
                    // старый /tracks Spotify больше не принимает.
                    let path = format!(
                        "/playlists/{}/items",
                        urlencoding::encode(&playlist_id)
                    );
                    let body = serde_json::json!({ "items": [{ "uri": uri }] });
                    match api.request(reqwest::Method::DELETE, &path, Some(&body), None) {
                        Ok(_) => {
                            eprintln!("[playlist] трек убран из «{playlist_name}»");
                            // Кэш треков плейлиста тоже чистим, иначе при
                            // следующем открытии в течение суток трек вернётся.
                            let key = format!("pl_{playlist_id}");
                            if let Some((_, mut list)) = cache_load::<Vec<Track>>(&key) {
                                list.retain(|t| t.uri != uri);
                                cache_save(&key, &list);
                            }
                            Some(Evt::PlaylistItemRemoved(playlist_id, uri))
                        }
                        Err(e) => Some(Evt::Error(scope_hint(e, "изменить плейлист"))),
                    }
                }
                Req::EditPlaylist { id, name, desc } => {
                    let path = format!("/playlists/{}", urlencoding::encode(&id));
                    let body = serde_json::json!({
                        "name": &name,
                        "description": &desc,
                    });
                    match api.request(reqwest::Method::PUT, &path, Some(&body), None) {
                        Ok(_) => {
                            eprintln!("[playlist] сведения обновлены: {name}");
                            // Правка локального кэша: иначе после перезапуска
                            // (когда Web API недоступен) вернулось бы старое название.
                            if let Some((_, mut list)) = cache_load::<Vec<Playlist>>("playlists") {
                                for p in &mut list {
                                    if p.id == id {
                                        p.name = name.clone();
                                        p.description = desc.clone();
                                    }
                                }
                                cache_save("playlists", &list);
                            }
                            Some(Evt::PlaylistUpdated(id, name, desc))
                        }
                        Err(e) => Some(Evt::Error(scope_hint(e, "изменить плейлист"))),
                    }
                }
                Req::DeletePlaylist { id } => {
                    let path = format!(
                        "/playlists/{}/followers",
                        urlencoding::encode(&id)
                    );
                    match api.request(reqwest::Method::DELETE, &path, None, None) {
                        Ok(_) => {
                            eprintln!("[playlist] удалён: {id}");
                            let _ = std::fs::remove_file(cache_path(&cache_key(&format!(
                                "pl_{id}"
                            ))));
                            if let Some((_, mut list)) = cache_load::<Vec<Playlist>>("playlists") {
                                list.retain(|p| p.id != id);
                                cache_save("playlists", &list);
                            }
                            Some(Evt::PlaylistDeleted(id))
                        }
                        Err(e) => Some(Evt::Error(scope_hint(e, "удалить плейлист"))),
                    }
                }
                Req::FollowArtist { id, follow } => {
                    let path = format!(
                        "/me/following?type=artist&ids={}",
                        urlencoding::encode(&id)
                    );
                    let method = if follow {
                        reqwest::Method::PUT
                    } else {
                        reqwest::Method::DELETE
                    };
                    // Пустое тело обязательно: без Content-Length Spotify отвечает 411.
                    match api.request(method, &path, Some(&serde_json::json!({})), None) {
                        Ok(_) => {
                            eprintln!(
                                "[artist] {}: {id}",
                                if follow { "подписка" } else { "отписка" }
                            );
                            // Кэш страницы исполнителя тоже обновляем: иначе
                            // после перезапуска без сети вернулась бы старая кнопка.
                            let key = format!("artist_{id}");
                            if let Some((_, mut a)) = cache_load::<Artist>(&key) {
                                a.following = follow;
                                cache_save(&key, &a);
                            }
                            Some(Evt::ArtistFollowed(id, follow))
                        }
                        Err(e) => Some(Evt::Error(scope_hint(
                            e,
                            if follow {
                                "подписаться на исполнителя"
                            } else {
                                "отписаться от исполнителя"
                            },
                        ))),
                    }
                }
                Req::FollowStatus { id } => {
                    // Молча: из региона запрос не пройдёт, и это не ошибка,
                    // а старая кнопка не должна мигать баннером.
                    if id.is_empty() {
                        None
                    } else {
                        let path = format!(
                            "/me/following/contains?type=artist&ids={}",
                            urlencoding::encode(&id)
                        );
                        match api.get(&path) {
                            Ok(v) => v
                                .as_array()
                                .and_then(|x| x.first())
                                .and_then(|x| x.as_bool())
                                .map(|f| Evt::ArtistFollowStatus(id, f)),
                            Err(e) => {
                                eprintln!("[artist] статус подписки {id}: {e}");
                                None
                            }
                        }
                    }
                }
                Req::CreatePlaylist {
                    user,
                    name,
                    desc,
                    public,
                } => {
                    if user.is_empty() {
                        Some(Evt::Error(
                            "Профиль Spotify ещё не загрузился — попробуй через секунду.".into(),
                        ))
                    } else {
                        let body = serde_json::json!({
                            "name": name,
                            "description": desc,
                            "public": public,
                        });
                        let path = format!("/users/{}/playlists", urlencoding::encode(&user));
                        match api.request(reqwest::Method::POST, &path, Some(&body), None) {
                            Ok(Some(v)) => {
                                // Кэш списка устарел: без этого новый плейлист
                                // не появился бы до перезапуска.
                                let _ = std::fs::remove_file(cache_path("playlists"));
                                Some(Evt::PlaylistCreated(Playlist {
                                    id: v
                                        .get("id")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    name: v
                                        .get("name")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    image: v
                                        .pointer("/images/0/url")
                                        .and_then(|x| x.as_str())
                                        .map(String::from),
                                    total: 0,
                                    description: v
                                        .get("description")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                }))
                            }
                            Ok(None) => Some(Evt::Error(
                                "Spotify не вернул созданный плейлист.".into(),
                            )),
                            Err(e) => {
                                let msg = if e.contains("Insufficient client scope")
                                    || e.to_lowercase().contains("scope")
                                {
                                    "Spotify не разрешил создать плейлист: аккаунт подключён \
                                     без нужного права. Открой Настройки → Аккаунт → \
                                     «Переподключить Spotify» и войди заново."
                                        .to_string()
                                } else {
                                    e
                                };
                                Some(Evt::Error(msg))
                            }
                        }
                    }
                }

                Req::Devices => api
                    .request(reqwest::Method::GET, "/me/player/devices", None, None)
                    .map(|v| {
                        let list = v
                            .and_then(|v| v.get("devices").cloned())
                            .and_then(|d| d.as_array().cloned())
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|d| {
                                Some(Device {
                                    id: d.get("id")?.as_str()?.to_string(),
                                    name: d
                                        .get("name")
                                        .and_then(|n| n.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    is_active: d
                                        .get("is_active")
                                        .and_then(|b| b.as_bool())
                                        .unwrap_or(false),
                                })
                            })
                            .collect();
                        Some(Evt::Devices(list))
                    })
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::PlayerState => api
                    .request(reqwest::Method::GET, "/me/player", None, None)
                    .map(|v| {
                        let Some(v) = v else {
                            return Some(Evt::Player(None));
                        };
                        let item = v.get("item").unwrap_or(&serde_json::Value::Null);
                        let track = if item.is_null() {
                            None
                        } else {
                            track_from(item)
                        };
                        Some(Evt::Player(Some(PlayerState {
                            playing: v
                                .get("is_playing")
                                .and_then(|b| b.as_bool())
                                .unwrap_or(false),
                            shuffle: v
                                .get("shuffle_state")
                                .and_then(|b| b.as_bool())
                                .unwrap_or(false),
                            context: v
                                .get("context")
                                .and_then(|c| c.get("uri"))
                                .and_then(|u| u.as_str())
                                .unwrap_or("")
                                .to_string(),
                            progress_ms: v
                                .get("progress_ms")
                                .and_then(|p| p.as_u64())
                                .unwrap_or(0) as u32,
                            duration_ms: item
                                .get("duration_ms")
                                .and_then(|d| d.as_u64())
                                .unwrap_or(0) as u32,
                            volume: v
                                .get("device")
                                .and_then(|d| d.get("volume_percent"))
                                .and_then(|x| x.as_u64())
                                .map(|x| x.min(100) as u8),
                            active_device: v
                                .get("device")
                                .and_then(|d| d.get("id"))
                                .and_then(|x| x.as_str())
                                .map(String::from),
                            item_kind: v
                                .get("item")
                                .and_then(|i| i.get("type"))
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string(),
                            playing_type: v
                                .get("currently_playing_type")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string(),
                            track,
                        })))
                    })
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Lyrics {
                    uri,
                    title,
                    artist,
                    album,
                    duration_ms,
                } => Some(Evt::Lyrics(fetch_lyrics(
                    &uri,
                    &title,
                    &artist,
                    &album,
                    duration_ms,
                ))),
                Req::NewReleases => {
                    // Свежий кэш — без запросов к сети.
                    if let Some((age, list)) = cache_load::<Vec<NewRelease>>("new_releases") {
                        if age < 6 * 3600 {
                            eprintln!("[cache] новые релизы ({} шт., {age} с)", list.len());
                            if tx.send(Evt::NewReleases(list)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                    let cl = crate::net::client(Duration::from_secs(10));
                    let list = build_new_releases(&cl);
                    eprintln!("[new] новых релизов: {}", list.len());
                    if !list.is_empty() {
                        cache_save("new_releases", &list);
                    }
                    Some(Evt::NewReleases(list))
                }
                Req::Recent => api
                    .request(
                        reqwest::Method::GET,
                        "/me/player/recently-played?limit=50",
                        None,
                        None,
                    )
                    .map(|v| {
                        let items = v
                            .and_then(|v| v.get("items").cloned())
                            .and_then(|i| i.as_array().cloned())
                            .unwrap_or_default();
                        let mut out: Vec<Track> = Vec::new();
                        for it in items {
                            let Some(t) = it.get("track").and_then(track_from) else {
                                continue;
                            };
                            // Один и тот же трек мог играть несколько раз подряд.
                            if out.last().map(|p| p.uri != t.uri).unwrap_or(true) {
                                out.push(t);
                            }
                        }
                        Some(Evt::Recent(out))
                    })
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Transfer(device) => api
                    .request(
                        reqwest::Method::PUT,
                        "/me/player",
                        Some(&serde_json::json!({ "device_ids": [device] })),
                        None,
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Play {
                    device,
                    uris,
                    context,
                    offset_pos,
                    offset_uri,
                } => {
                    let mut body = serde_json::Map::new();
                    if let Some(u) = uris {
                        body.insert("uris".into(), serde_json::json!(u));
                    }
                    if let Some(c) = context {
                        body.insert("context_uri".into(), serde_json::json!(c));
                    }
                    if let Some(p) = offset_pos {
                        body.insert("offset".into(), serde_json::json!({ "position": p }));
                    } else if let Some(u) = offset_uri {
                        body.insert("offset".into(), serde_json::json!({ "uri": u }));
                    }
                    body.insert("position_ms".into(), serde_json::json!(0));
                    api.request(
                        reqwest::Method::PUT,
                        "/me/player/play",
                        Some(&serde_json::Value::Object(body)),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e)))
                }
                Req::Pause(device) => api
                    .request(
                        reqwest::Method::PUT,
                        "/me/player/pause",
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Resume(device) => api
                    .request(
                        reqwest::Method::PUT,
                        "/me/player/play",
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Next(device) => api
                    .request(
                        reqwest::Method::POST,
                        "/me/player/next",
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Prev(device) => api
                    .request(
                        reqwest::Method::POST,
                        "/me/player/previous",
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Seek(device, pos) => api
                    .request(
                        reqwest::Method::PUT,
                        &format!("/me/player/seek?position_ms={pos}"),
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::SetVolume(device, vol) => api
                    .request(
                        reqwest::Method::PUT,
                        &format!("/me/player/volume?volume_percent={}", vol.min(100)),
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Shuffle(device, on) => {
                    // После старта трека Spotify нужно мгновение, чтобы
                    // команда перемешивания применилась к активной сессии.
                    std::thread::sleep(Duration::from_millis(250));
                    api.request(
                        reqwest::Method::PUT,
                        &format!("/me/player/shuffle?state={on}"),
                        Some(&serde_json::json!({})),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e)))
                }
                Req::Dj(device) => api
                    .request(
                        reqwest::Method::PUT,
                        "/me/player/play",
                        Some(&serde_json::json!({ "context_uri": DJ_CONTEXT })),
                        Some(&device),
                    )
                    .map(|_| None)
                    .unwrap_or_else(|e| Some(Evt::Error(e))),
                Req::Similar {
                    device,
                    artist,
                    current,
                    heard,
                } => match api.similar(&artist, &current, &heard) {
                    Ok(Some(t)) => {
                        let queued = t.clone();
                        match api.request(
                            reqwest::Method::POST,
                            &format!(
                                "/me/player/queue?uri={}",
                                urlencoding::encode(&t.uri)
                            ),
                            Some(&serde_json::json!({})),
                            Some(&device),
                        ) {
                            Ok(_) => {
                                eprintln!("[smart] в очередь: {} — {}", t.name, t.artists);
                                Some(Evt::Queued(queued))
                            }
                            Err(e) => {
                                eprintln!("[smart] не удалось поставить в очередь: {e}");
                                None
                            }
                        }
                    }
                    Ok(None) => None,
                    Err(e) => {
                        eprintln!("[smart] не нашёл похожий трек: {e}");
                        None
                    }
                },
            };
            if let Some(evt) = evt {
                if tx.send(evt).is_err() {
                    break;
                }
            }
            ctx.request_repaint();
        }
    });
}

/// Отдельный поток для обложек: картинки не должны стоять в очереди за
/// библиотекой (а «Любимые» — это тысячи треков) и наоборот.
/// Обложки Spotify лежат на i.scdn.co, но этот хост из России часто
/// недоступен. Те же файлы отдают зеркала image-cdn-*.spotifycdn.com.
fn image_candidates(url: &str) -> Vec<String> {
    match url.strip_prefix("https://i.scdn.co/image/") {
        Some(hash) => vec![
            format!("https://image-cdn-fa.spotifycdn.com/image/{hash}"),
            format!("https://image-cdn-ak.spotifycdn.com/image/{hash}"),
            url.to_string(),
        ],
        None => vec![url.to_string()],
    }
}

fn fetch_image(cl: &reqwest::blocking::Client, url: &str) -> Result<Vec<u8>, String> {
    let mut last = String::from("не удалось скачать");
    for cand in image_candidates(url) {
        match cl
            .get(&cand)
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.bytes())
        {
            Ok(b) => return Ok(b.to_vec()),
            Err(e) => last = format!("{cand}: {e}"),
        }
    }
    Err(last)
}

/// Текст песни с lrclib.net — открытая база текстов, без ключей и региональных
/// ограничений. Сначала просим точное совпадение, потом ищем похожее.
fn fetch_lyrics(
    uri: &str,
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u32,
) -> Lyrics {
    let mut out = Lyrics {
        uri: uri.to_string(),
        ..Default::default()
    };
    if title.trim().is_empty() {
        return out;
    }
    let Ok(cl) = reqwest::blocking::Client::builder()
        .user_agent("spotylite/0.1 (https://lrclib.net)")
        .timeout(Duration::from_secs(12))
        .build()
    else {
        return out;
    };
    let mut url = format!(
        "https://lrclib.net/api/get?artist_name={}&track_name={}",
        urlencoding::encode(artist),
        urlencoding::encode(title)
    );
    if !album.trim().is_empty() {
        url.push_str("&album_name=");
        url.push_str(&urlencoding::encode(album));
    }
    if duration_ms > 0 {
        url.push_str(&format!("&duration={}", duration_ms / 1000));
    }
    let mut found: Option<serde_json::Value> = None;
    if let Ok(r) = cl.get(&url).send() {
        if r.status().is_success() {
            found = r.json().ok();
        }
    }
    if found.is_none() {
        let u2 = format!(
            "https://lrclib.net/api/search?track_name={}&artist_name={}",
            urlencoding::encode(title),
            urlencoding::encode(artist)
        );
        if let Ok(r) = cl.get(&u2).send() {
            if r.status().is_success() {
                if let Ok(list) = r.json::<Vec<serde_json::Value>>() {
                    found = list.into_iter().find(|v| {
                        let syn = v
                            .get("syncedLyrics")
                            .and_then(|x| x.as_str())
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false);
                        let plain = v
                            .get("plainLyrics")
                            .and_then(|x| x.as_str())
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false);
                        syn || plain
                    });
                }
            }
        }
    }
    let Some(v) = found else { return out };
    if let Some(syn) = v.get("syncedLyrics").and_then(|x| x.as_str()) {
        let lines = parse_lrc(syn);
        if !lines.is_empty() {
            out.synced = true;
            out.lines = lines;
            return out;
        }
    }
    if let Some(plain) = v.get("plainLyrics").and_then(|x| x.as_str()) {
        out.lines = plain
            .lines()
            .map(|l| LyricLine {
                ms: 0,
                text: l.trim().to_string(),
            })
            .collect();
    }
    out
}

/// Разбор LRC: «[01:23.45] строка».
fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(tail) = rest.strip_prefix('[') {
            let Some(end) = tail.find(']') else { break };
            let Some(ms) = lrc_time(&tail[..end]) else {
                break;
            };
            stamps.push(ms);
            rest = tail[end + 1..].trim_start();
        }
        if stamps.is_empty() {
            continue;
        }
        let line = rest.trim().to_string();
        for ms in stamps {
            out.push(LyricLine {
                ms,
                text: line.clone(),
            });
        }
    }
    out.sort_by_key(|l| l.ms);
    out
}

fn lrc_time(s: &str) -> Option<u32> {
    let (min, rest) = s.split_once(':')?;
    let min: u32 = min.trim().parse().ok()?;
    let (sec, frac) = match rest.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    let sec: u32 = sec.trim().parse().ok()?;
    let mut ms = 0;
    if let Some(f) = frac {
        let digits: String = f.chars().filter(|c| c.is_ascii_digit()).take(3).collect();
        if digits.is_empty() {
            return None;
        }
        let v: u32 = digits.parse().ok()?;
        ms = match digits.len() {
            1 => v * 100,
            2 => v * 10,
            _ => v,
        };
    }
    Some(min * 60_000 + sec * 1000 + ms)
}

pub fn spawn_images(tx: Sender<Evt>, rx: Receiver<Req>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let cl = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .expect("http client");
        while let Ok(req) = rx.recv() {
            if let Req::Image(url) = req {
                match fetch_image(&cl, &url) {
                    Ok(bytes) => {
                        if tx.send(Evt::Image(url, bytes)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                    Err(e) => {
                        eprintln!("[img] {e}");
                        let _ = tx.send(Evt::ImageFailed(url));
                        ctx.request_repaint();
                    }
                }
            }
        }
    });
}
