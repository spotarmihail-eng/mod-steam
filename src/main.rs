use anyhow::{anyhow, bail, Context, Result};
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use url::Url;
use uuid::Uuid;
use zip::ZipArchive;

const APP_NAME: &str = "Pristal-STEAM";
const APP_VERSION: &str = "0.1.0";
const BG: Color32 = Color32::from_rgb(12, 16, 25);
const SIDEBAR: Color32 = Color32::from_rgb(15, 20, 31);
const PANEL: Color32 = Color32::from_rgb(21, 28, 42);
const PANEL_ALT: Color32 = Color32::from_rgb(26, 34, 50);
const LINE: Color32 = Color32::from_rgb(42, 53, 73);
const TEXT: Color32 = Color32::from_rgb(235, 240, 249);
const MUTED: Color32 = Color32::from_rgb(142, 155, 176);
const ACCENT: Color32 = Color32::from_rgb(117, 112, 255);
const TEAL: Color32 = Color32::from_rgb(55, 207, 183);
const RED: Color32 = Color32::from_rgb(242, 103, 120);
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct LibraryData {
    #[serde(default)]
    games: Vec<Game>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Game {
    id: Uuid,
    name: String,
    path: String,
    #[serde(default)]
    mods: Vec<ModEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ModEntry {
    id: Uuid,
    name: String,
    version: String,
    source_url: String,
    archive_path: String,
    category: String,
    enabled: bool,
    #[serde(default)]
    update_available: bool,
    #[serde(default)]
    latest_version: Option<String>,
    #[serde(default)]
    installed_files: Vec<InstalledFile>,
}

#[derive(Clone, Serialize, Deserialize)]
struct InstalledFile {
    relative_path: String,
    installed_hash: String,
    backup_path: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Dashboard,
    Games,
    Mods,
    Updates,
    Settings,
}

#[derive(Clone)]
enum Action {
    OpenAddGame,
    OpenAddMod,
    ImportMod,
    SelectGame(Uuid),
    SelectMod(Uuid),
    ToggleMod(Uuid),
    CheckUpdates,
    UpdateMod(Uuid),
    Navigate(Page),
}

struct PristalApp {
    library: LibraryData,
    selected_game: Option<Uuid>,
    selected_mod: Option<Uuid>,
    page: Page,
    search: String,
    category_filter: String,
    show_add_game: bool,
    show_add_mod: bool,
    new_game_name: String,
    new_game_path: String,
    new_mod_name: String,
    new_mod_url: String,
    new_mod_category: String,
    details_open: bool,
    status: String,
    status_error: bool,
    busy: bool,
    steam_candidates: Vec<(String, String)>,
    show_steam_picker: bool,
    selected_steam_candidate: Option<usize>,
}

impl PristalApp {
    fn new() -> Self {
        let mut library = load_library().unwrap_or_default();
        // Discover Steam games at startup and add new installations automatically.
        let discovered = discover_steam_games();
        let mut added = 0usize;
        for (name, path) in discovered {
            let already_listed = library.games.iter().any(|game| game.path.eq_ignore_ascii_case(&path));
            if !already_listed {
                library.games.push(Game {
                    id: Uuid::new_v4(),
                    name,
                    path,
                    mods: Vec::new(),
                });
                added += 1;
            }
        }
        let selected_game = library.games.first().map(|g| g.id);
        let mut status = if added > 0 {
            format!("Steam: автоматически найдено и добавлено новых игр: {added}")
        } else {
            format!("Проверка Steam завершена. Игр в библиотеке: {}", library.games.len())
        };
        let mut status_error = false;
        if added > 0 {
            if let Err(error) = save_library(&library) {
                status = format!("Игры найдены, но не удалось сохранить библиотеку: {error}");
                status_error = true;
            }
        }
        Self {
            library,
            selected_game,
            selected_mod: None,
            page: Page::Dashboard,
            search: String::new(),
            category_filter: "Все".to_owned(),
            show_add_game: false,
            show_add_mod: false,
            new_game_name: String::new(),
            new_game_path: String::new(),
            new_mod_name: String::new(),
            new_mod_url: String::new(),
            new_mod_category: "Другое".to_owned(),
            details_open: true,
            status,
            status_error,
            busy: false,
            steam_candidates: Vec::new(),
            show_steam_picker: false,
            selected_steam_candidate: None,
        }
    }

    fn scan_steam_library(&mut self) {
        let discovered = discover_steam_games();
        let found = discovered.len();
        let mut added = 0usize;
        for (name, path) in discovered {
            let already_listed = self.library.games.iter().any(|game| game.path.eq_ignore_ascii_case(&path));
            if !already_listed {
                let game = Game {
                    id: Uuid::new_v4(),
                    name,
                    path,
                    mods: Vec::new(),
                };
                if self.selected_game.is_none() {
                    self.selected_game = Some(game.id);
                }
                self.library.games.push(game);
                added += 1;
            }
        }
        if added > 0 {
            self.save();
        }
        self.set_status(
            format!("Сканирование Steam завершено: найдено {found}, добавлено новых игр: {added}."),
            false,
        );
    }

    fn set_status(&mut self, message: impl Into<String>, error: bool) {
        self.status = message.into();
        self.status_error = error;
    }

    fn selected_game_ref(&self) -> Option<&Game> {
        self.library.games.iter().find(|g| Some(g.id) == self.selected_game)
    }

    fn selected_game_mut(&mut self) -> Option<&mut Game> {
        self.library.games.iter_mut().find(|g| Some(g.id) == self.selected_game)
    }

    fn save(&mut self) {
        if let Err(e) = save_library(&self.library) {
            self.set_status(format!("Не удалось сохранить библиотеку: {e}"), true);
        }
    }

    fn add_game(&mut self) {
        let name = self.new_game_name.trim().to_owned();
        let path = PathBuf::from(self.new_game_path.trim());
        if name.is_empty() || !path.is_dir() {
            self.set_status("Укажи название игры и существующую папку игры.", true);
            return;
        }
        let game = Game {
            id: Uuid::new_v4(),
            name: name.clone(),
            path: path.to_string_lossy().to_string(),
            mods: Vec::new(),
        };
        self.selected_game = Some(game.id);
        self.selected_mod = None;
        self.library.games.push(game);
        self.new_game_name.clear();
        self.new_game_path.clear();
        self.show_add_game = false;
        self.save();
        self.set_status(format!("Игра «{name}» добавлена."), false);
    }

    fn import_mod_file(&mut self) {
        let Some(game_id) = self.selected_game else {
            self.set_status("Сначала добавь игру в библиотеку.", true);
            return;
        };
        let Some(file) = rfd::FileDialog::new()
            .set_title("Выбери ZIP-архив мода")
            .add_filter("ZIP archive", &["zip"])
            .pick_file()
        else {
            return;
        };

        let Some(name) = file.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
            self.set_status("Не удалось определить имя архива.", true);
            return;
        };
        match fs::read(&file).context("Не удалось прочитать ZIP") {
            Ok(bytes) => {
                if let Err(e) = self.add_mod_bytes(game_id, name.clone(), String::new(), "1.0".to_owned(), "Другое".to_owned(), &bytes) {
                    self.set_status(format!("Импорт не выполнен: {e:#}"), true);
                } else {
                    self.set_status(format!("Мод «{name}» добавлен."), false);
                }
            }
            Err(e) => self.set_status(format!("Ошибка чтения архива: {e:#}"), true),
        }
    }

    fn add_mod_from_url(&mut self) {
        if self.busy {
            return;
        }
        let Some(game_id) = self.selected_game else {
            self.set_status("Сначала добавь игру в библиотеку.", true);
            return;
        };
        let url = self.new_mod_url.trim().to_owned();
        if url.is_empty() {
            self.set_status("Вставь ссылку на мод.", true);
            return;
        }
        self.busy = true;
        self.set_status("Загружаю архив мода…", false);
        match download_mod_source(&url) {
            Ok((bytes, version)) => {
                let name = if self.new_mod_name.trim().is_empty() {
                    guess_mod_name(&url)
                } else {
                    self.new_mod_name.trim().to_owned()
                };
                let version = version.unwrap_or_else(|| "1.0".to_owned());
                match self.add_mod_bytes(game_id, name.clone(), url.clone(), version.clone(), self.new_mod_category.clone(), &bytes) {
                    Ok(()) => {
                        self.new_mod_url.clear();
                        self.new_mod_name.clear();
                        self.show_add_mod = false;
                        self.set_status(format!("«{name}» загружен — версия {version}."), false);
                    }
                    Err(e) => self.set_status(format!("Архив не добавлен: {e:#}"), true),
                }
            }
            Err(e) => self.set_status(format!("Не удалось загрузить мод: {e:#}"), true),
        }
        self.busy = false;
    }

    fn add_mod_bytes(&mut self, game_id: Uuid, name: String, source_url: String, version: String, category: String, bytes: &[u8]) -> Result<()> {
        if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
            bail!("архив больше 512 МБ");
        }
        validate_zip(bytes)?;
        let mod_id = Uuid::new_v4();
        let archive_path = app_dir()?.join("archives").join(format!("{mod_id}.zip"));
        fs::create_dir_all(archive_path.parent().context("Нет папки archives")?)?;
        fs::write(&archive_path, bytes)?;
        let game = self.library.games.iter_mut().find(|g| g.id == game_id).context("Игра больше не существует")?;
        game.mods.push(ModEntry {
            id: mod_id,
            name,
            version,
            source_url,
            archive_path: archive_path.to_string_lossy().to_string(),
            category,
            enabled: false,
            update_available: false,
            latest_version: None,
            installed_files: Vec::new(),
        });
        self.selected_mod = Some(mod_id);
        self.save();
        Ok(())
    }

    fn toggle_mod(&mut self, mod_id: Uuid) {
        let Some(game_index) = self.library.games.iter().position(|g| Some(g.id) == self.selected_game) else {
            self.set_status("Игра не выбрана.", true);
            return;
        };
        let Some(mod_index) = self.library.games[game_index].mods.iter().position(|m| m.id == mod_id) else {
            return;
        };
        let game = self.library.games[game_index].clone();
        let mod_entry = game.mods[mod_index].clone();
        let result = if mod_entry.enabled {
            disable_mod_files(Path::new(&game.path), &mod_entry.installed_files)
        } else {
            let other_mods: Vec<ModEntry> = game.mods.iter().filter(|m| m.id != mod_id).cloned().collect();
            install_mod_files(Path::new(&game.path), mod_id, Path::new(&mod_entry.archive_path), &other_mods)
                .map(|files| {
                    self.library.games[game_index].mods[mod_index].installed_files = files;
                })
        };
        match result {
            Ok(()) => {
                let enabled = !mod_entry.enabled;
                self.library.games[game_index].mods[mod_index].enabled = enabled;
                if !enabled {
                    self.library.games[game_index].mods[mod_index].installed_files.clear();
                }
                self.save();
                self.set_status(if enabled {
                    format!("Мод «{}» включён.", mod_entry.name)
                } else {
                    format!("Мод «{}» выключен, исходные файлы восстановлены.", mod_entry.name)
                }, false);
            }
            Err(e) => self.set_status(format!("Операция отменена: {e:#}"), true),
        }
    }

    fn check_updates(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.set_status("Проверяю обновления GitHub…", false);
        let mut found = 0usize;
        let mut checked = 0usize;
        for game in &mut self.library.games {
            for mod_entry in &mut game.mods {
                if let Some((owner, repo)) = github_owner_repo(&mod_entry.source_url) {
                    checked += 1;
                    match latest_github_release(&owner, &repo) {
                        Ok(Some(version)) => {
                            let available = version != mod_entry.version;
                            if available {
                                found += 1;
                            }
                            mod_entry.latest_version = Some(version);
                            mod_entry.update_available = available;
                        }
                        Ok(None) => {
                            mod_entry.latest_version = None;
                            mod_entry.update_available = false;
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        self.save();
        self.busy = false;
        self.set_status(format!("Проверено GitHub-модов: {checked}. Доступно обновлений: {found}."), false);
    }

    fn update_mod(&mut self, mod_id: Uuid) {
        if self.busy {
            return;
        }
        let Some((game_index, mod_index)) = self.library.games.iter().enumerate()
            .find_map(|(gi, g)| g.mods.iter().position(|m| m.id == mod_id).map(|mi| (gi, mi)))
        else {
            return;
        };
        let game = self.library.games[game_index].clone();
        let old_mod = game.mods[mod_index].clone();
        if old_mod.source_url.is_empty() {
            self.set_status("Для этого мода нет ссылки на источник обновления.", true);
            return;
        }
        self.busy = true;
        self.set_status(format!("Загружаю обновление «{}»…", old_mod.name), false);
        let result = (|| -> Result<()> {
            let (new_bytes, version) = download_mod_source(&old_mod.source_url)?;
            validate_zip(&new_bytes)?;
            let new_version = version.unwrap_or_else(|| old_mod.latest_version.clone().unwrap_or_else(|| "Обновлено".to_owned()));
            if old_mod.enabled {
                disable_mod_files(Path::new(&game.path), &old_mod.installed_files)?;
            }
            let archive_path = PathBuf::from(&old_mod.archive_path);
            let old_bytes = fs::read(&archive_path)?;
            fs::write(&archive_path, &new_bytes)?;
            let installed = if old_mod.enabled {
                let other_mods: Vec<ModEntry> = game.mods.iter().filter(|m| m.id != mod_id).cloned().collect();
                match install_mod_files(Path::new(&game.path), mod_id, &archive_path, &other_mods) {
                    Ok(files) => files,
                    Err(e) => {
                        let _ = fs::write(&archive_path, old_bytes);
                        let _ = install_mod_files(Path::new(&game.path), mod_id, &archive_path, &other_mods);
                        return Err(e);
                    }
                }
            } else {
                Vec::new()
            };
            let current = &mut self.library.games[game_index].mods[mod_index];
            current.version = new_version.clone();
            current.latest_version = None;
            current.update_available = false;
            current.installed_files = installed;
            Ok(())
        })();
        self.busy = false;
        match result {
            Ok(()) => {
                self.save();
                self.set_status(format!("«{}» обновлён.", old_mod.name), false);
            }
            Err(e) => self.set_status(format!("Не удалось обновить мод: {e:#}"), true),
        }
    }

    fn remove_mod(&mut self, mod_id: Uuid) {
        let Some(game_index) = self.library.games.iter().position(|g| Some(g.id) == self.selected_game) else { return; };
        let Some(index) = self.library.games[game_index].mods.iter().position(|m| m.id == mod_id) else { return; };
        if self.library.games[game_index].mods[index].enabled {
            self.set_status("Сначала выключи мод, затем удаляй его из библиотеки.", true);
            return;
        }
        let removed = self.library.games[game_index].mods.remove(index);
        let _ = fs::remove_file(removed.archive_path);
        if self.selected_mod == Some(mod_id) {
            self.selected_mod = None;
        }
        self.save();
        self.set_status(format!("«{}» удалён из библиотеки.", removed.name), false);
    }

    fn draw_sidebar(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        egui::SidePanel::left("main_sidebar")
            .exact_width(232.0)
            .resizable(false)
            .frame(Frame::new().fill(SIDEBAR).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(38.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, CornerRadius::same(12), ACCENT);
                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "P", FontId::proportional(24.0), Color32::WHITE);
                        ui.add_space(9.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("PRISTAL").size(17.0).strong().color(TEXT));
                            ui.label(RichText::new("STEAM MOD MANAGER").size(8.5).strong().color(MUTED));
                        });
                    });
                    ui.add_space(30.0);
                    ui.label(RichText::new("РАБОЧЕЕ ПРОСТРАНСТВО").size(9.0).strong().color(MUTED));
                    ui.add_space(10.0);
                    sidebar_button(ui, "⌂", "Обзор", self.page == Page::Dashboard, || actions.push(Action::Navigate(Page::Dashboard)));
                    sidebar_button(ui, "▣", "Мои игры", self.page == Page::Games, || actions.push(Action::Navigate(Page::Games)));
                    sidebar_button(ui, "◇", "Все моды", self.page == Page::Mods, || actions.push(Action::Navigate(Page::Mods)));
                    sidebar_button(ui, "↻", "Обновления", self.page == Page::Updates, || actions.push(Action::Navigate(Page::Updates)));
                    ui.add_space(24.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("МОЯ БИБЛИОТЕКА").size(9.0).strong().color(MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button(RichText::new("+").color(TEAL).strong()).clicked() {
                                actions.push(Action::OpenAddGame);
                            }
                        });
                    });
                    ui.add_space(9.0);
                    let games: Vec<(Uuid, String, usize)> = self.library.games.iter().map(|g| {
                        (g.id, g.name.clone(), g.mods.len())
                    }).collect();
                    if games.is_empty() {
                        ui.label(RichText::new("Добавь первую игру,\nчтобы начать работу.").size(11.0).color(MUTED));
                    }
                    for (id, name, count) in games {
                        let selected = self.selected_game == Some(id);
                        let fill = if selected { PANEL_ALT } else { Color32::TRANSPARENT };
                        let response = ui.add_sized(
                            [ui.available_width(), 43.0],
                            egui::Button::new(
                                RichText::new(format!("▸   {name}")).size(12.0).color(if selected { TEXT } else { MUTED })
                            ).fill(fill).stroke(Stroke::NONE).corner_radius(CornerRadius::same(9)),
                        );
                        if response.clicked() {
                            actions.push(Action::SelectGame(id));
                        }
                        let _ = count;
                    }
                    ui.add_space(12.0);
                    if ui.add_sized(
                        [ui.available_width(), 36.0],
                        egui::Button::new(RichText::new("+  Добавить игру").size(11.0).color(TEAL))
                            .fill(Color32::from_rgb(18, 44, 49))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(35, 91, 94)))
                            .corner_radius(CornerRadius::same(9)),
                    ).clicked() {
                        actions.push(Action::OpenAddGame);
                    }
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("Версия {APP_VERSION}")).size(10.0).color(MUTED));
                        ui.label(RichText::new("Локальная библиотека модов").size(9.0).color(MUTED));
                        if ui.add_sized(
                            [ui.available_width(), 36.0],
                            egui::Button::new(RichText::new("⚙   Настройки").size(11.0).color(if self.page == Page::Settings { TEXT } else { MUTED }))
                                .fill(if self.page == Page::Settings { PANEL_ALT } else { Color32::TRANSPARENT })
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(9)),
                        ).clicked() {
                            actions.push(Action::Navigate(Page::Settings));
                        }
                    });
                });
            });
    }

    fn draw_details(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("details_panel")
            .exact_width(294.0)
            .resizable(false)
            .frame(Frame::new().fill(SIDEBAR).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("ДЕТАЛИ МОДА").size(10.0).strong().color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button(RichText::new("×").color(MUTED)).clicked() {
                            self.selected_mod = None;
                        }
                    });
                });
                ui.add_space(18.0);
                let selected = self.selected_game_ref().and_then(|g| {
                    g.mods.iter().find(|m| Some(m.id) == self.selected_mod).cloned()
                });
                if let Some(mod_entry) = selected {
                    let icon = category_icon(&mod_entry.category);
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(62.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, CornerRadius::same(16), PANEL_ALT);
                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, FontId::proportional(29.0), ACCENT);
                    ui.add_space(12.0);
                    ui.label(RichText::new(&mod_entry.name).size(18.0).strong().color(TEXT));
                    ui.label(RichText::new(format!("Версия {}", mod_entry.version)).size(11.0).color(MUTED));
                    ui.add_space(14.0);
                    status_pill(ui, if mod_entry.enabled { "АКТИВЕН" } else { "ВЫКЛЮЧЕН" }, if mod_entry.enabled { TEAL } else { MUTED });
                    if mod_entry.update_available {
                        ui.add_space(9.0);
                        status_pill(ui, "ЕСТЬ ОБНОВЛЕНИЕ", ACCENT);
                    }
                    ui.add_space(18.0);
                    detail_line(ui, "Категория", &mod_entry.category);
                    detail_line(ui, "Источник", source_label(&mod_entry.source_url));
                    detail_line(ui, "Файлов", &mod_entry.installed_files.len().to_string());
                    ui.add_space(18.0);
                    if !mod_entry.source_url.is_empty() {
                        ui.label(RichText::new("Источник мода").size(10.0).strong().color(MUTED));
                        ui.add_space(4.0);
                        ui.label(RichText::new(&mod_entry.source_url).size(10.0).color(MUTED));
                    }
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        if mod_entry.update_available {
                            if ui.add_sized([ui.available_width(), 38.0], primary_button("↓  Установить обновление")).clicked() {
                                self.update_mod(mod_entry.id);
                            }
                            ui.add_space(8.0);
                        }
                        let action_label = if mod_entry.enabled { "Выключить мод" } else { "Включить мод" };
                        if ui.add_sized([ui.available_width(), 40.0], if mod_entry.enabled { secondary_button(action_label) } else { primary_button(action_label) }).clicked() {
                            self.toggle_mod(mod_entry.id);
                        }
                        ui.add_space(8.0);
                        if ui.add_sized([ui.available_width(), 34.0], subtle_button("Удалить из библиотеки")).clicked() {
                            self.remove_mod(mod_entry.id);
                        }
                    });
                } else {
                    ui.add_space(28.0);
                    ui.vertical_centered(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(68.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 33.0, PANEL_ALT);
                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "◇", FontId::proportional(30.0), MUTED);
                        ui.add_space(12.0);
                        ui.label(RichText::new("Выбери мод").size(15.0).strong().color(TEXT));
                        ui.label(RichText::new("Здесь появятся его параметры,\nисточник и действия.").size(11.0).color(MUTED));
                    });
                }
            });
    }

    fn draw_central(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::same(24))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(match self.page {
                        Page::Dashboard => "ПАНЕЛЬ УПРАВЛЕНИЯ",
                        Page::Games => "КОЛЛЕКЦИЯ",
                        Page::Mods => "УПРАВЛЕНИЕ МОДАМИ",
                        Page::Updates => "ЦЕНТР ОБНОВЛЕНИЙ",
                        Page::Settings => "ПАРАМЕТРЫ ПРИЛОЖЕНИЯ",
                    }).size(9.0).strong().color(MUTED));
                    ui.add_space(3.0);
                    ui.label(RichText::new(match self.page {
                        Page::Dashboard | Page::Mods => self.selected_game_ref().map(|g| g.name.clone()).unwrap_or_else(|| "Твоя игровая библиотека".to_owned()),
                        Page::Games => "Мои игры".to_owned(),
                        Page::Updates => "Обновления модов".to_owned(),
                        Page::Settings => "Настройки Pristal-STEAM".to_owned(),
                    }).size(26.0).strong().color(TEXT));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_sized([38.0, 38.0], subtle_button("⋯")).clicked() {
                        self.details_open = !self.details_open;
                    }
                    if ui.add_sized([138.0, 38.0], primary_button("＋  Добавить мод")).clicked() {
                        actions.push(Action::OpenAddMod);
                    }
                    if ui.add_sized([126.0, 38.0], secondary_button("↓  Импорт ZIP")).clicked() {
                        actions.push(Action::ImportMod);
                    }
                });
            });
            ui.add_space(22.0);

            match self.page {
                Page::Games => self.draw_games_page(ui, actions),
                Page::Updates => self.draw_updates_page(ui, actions),
                Page::Settings => self.draw_settings_page(ui),
                Page::Dashboard | Page::Mods => self.draw_game_page(ui, actions),
            }
        });
    }

    fn draw_games_page(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} игр в библиотеке", self.library.games.len())).size(12.0).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(RichText::new("＋ Добавить игру").color(TEAL)).clicked() {
                    actions.push(Action::OpenAddGame);
                }
                if ui.button(RichText::new("↻ Сканировать Steam").color(TEXT)).clicked() {
                    self.scan_steam_library();
                }
            });
        });
        ui.add_space(12.0);
        let games = self.library.games.clone();
        if games.is_empty() {
            empty_state(ui, "Здесь пока пусто", "Добавь папку установленной игры Steam, чтобы управлять её модификациями.");
            return;
        }
        for row in games.chunks(2) {
            ui.horizontal(|ui| {
                for game in row {
                    let frame = Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE))
                        .corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(16));
                    frame.show(ui, |ui| {
                        ui.set_min_width((ui.available_width() - 18.0).max(170.0));
                        ui.horizontal(|ui| {
                            game_cover(ui, &game.name, 50.0);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&game.name).size(15.0).strong().color(TEXT));
                                ui.label(RichText::new(format!("{} модов", game.mods.len())).size(10.0).color(MUTED));
                            });
                        });
                        ui.add_space(9.0);
                        ui.label(RichText::new(&game.path).size(9.0).color(MUTED));
                        ui.add_space(10.0);
                        if ui.add_sized([ui.available_width(), 34.0], secondary_button("Открыть библиотеку модов")).clicked() {
                            actions.push(Action::SelectGame(game.id));
                            actions.push(Action::Navigate(Page::Dashboard));
                        }
                    });
                    ui.add_space(10.0);
                }
            });
            ui.add_space(10.0);
        }
    }

    fn draw_game_page(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(game) = self.selected_game_ref().cloned() else {
            empty_state(ui, "Добавь свою первую игру", "Укажи папку игры Steam — Pristal-STEAM создаст для неё отдельную библиотеку модов.");
            if ui.add(primary_button("＋  Добавить игру")).clicked() {
                actions.push(Action::OpenAddGame);
            }
            return;
        };

        let enabled = game.mods.iter().filter(|m| m.enabled).count();
        let updates = game.mods.iter().filter(|m| m.update_available).count();
        ui.horizontal(|ui| {
            metric_card(ui, "ВСЕГО МОДОВ", &game.mods.len().to_string(), "в библиотеке", ACCENT);
            metric_card(ui, "ВКЛЮЧЕНО", &enabled.to_string(), "активных модификаций", TEAL);
            metric_card(ui, "ОБНОВЛЕНИЯ", &updates.to_string(), "доступно сейчас", if updates > 0 { ACCENT } else { MUTED });
        });
        ui.add_space(22.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Модификации").size(17.0).strong().color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(secondary_button("↻ Проверить обновления")).clicked() {
                    actions.push(Action::CheckUpdates);
                }
            });
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_sized([ui.available_width().min(280.0), 34.0], egui::TextEdit::singleline(&mut self.search).hint_text("⌕  Поиск модов…"));
            ui.add_space(8.0);
            for category in ["Все", "Геймплей", "Графика", "Звук", "Интерфейс", "Другое"] {
                let selected = self.category_filter == category;
                let b = egui::Button::new(RichText::new(category).size(10.0).color(if selected { TEXT } else { MUTED }))
                    .fill(if selected { Color32::from_rgb(48, 48, 92) } else { PANEL })
                    .stroke(if selected { Stroke::new(1.0, ACCENT) } else { Stroke::new(1.0, LINE) })
                    .corner_radius(CornerRadius::same(8));
                if ui.add(b).clicked() {
                    self.category_filter = category.to_owned();
                }
            }
        });
        ui.add_space(14.0);

        let query = self.search.to_lowercase();
        let filtered: Vec<ModEntry> = game.mods.iter().filter(|m| {
            (self.category_filter == "Все" || m.category == self.category_filter)
                && (query.is_empty() || m.name.to_lowercase().contains(&query) || m.category.to_lowercase().contains(&query))
        }).cloned().collect();

        if filtered.is_empty() {
            empty_state(ui, if game.mods.is_empty() { "Модов пока нет" } else { "Ничего не найдено" },
                if game.mods.is_empty() { "Добавь мод по ссылке или импортируй ZIP-архив с компьютера." } else { "Измени запрос или выбери другую категорию." });
            if game.mods.is_empty() && ui.add(primary_button("＋  Добавить первый мод")).clicked() {
                actions.push(Action::OpenAddMod);
            }
            return;
        }

        for row in filtered.chunks(3) {
            ui.horizontal_top(|ui| {
                for mod_entry in row {
                    let width = ((ui.available_width() - 28.0) / 3.0).max(160.0);
                    Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(if self.selected_mod == Some(mod_entry.id) { 1.4 } else { 1.0 }, if self.selected_mod == Some(mod_entry.id) { ACCENT } else { LINE }))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_min_width(width);
                            ui.set_max_width(width);
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::hover());
                                ui.painter().rect_filled(rect, CornerRadius::same(11), PANEL_ALT);
                                ui.painter().text(rect.center(), Align2::CENTER_CENTER, category_icon(&mod_entry.category), FontId::proportional(20.0), ACCENT);
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(&mod_entry.name).size(12.0).strong().color(TEXT));
                                    ui.label(RichText::new(format!("v{}", mod_entry.version)).size(9.0).color(MUTED));
                                });
                            });
                            ui.add_space(11.0);
                            ui.horizontal(|ui| {
                                status_pill(ui, if mod_entry.enabled { "ВКЛЮЧЁН" } else { "ВЫКЛЮЧЕН" }, if mod_entry.enabled { TEAL } else { MUTED });
                                if mod_entry.update_available {
                                    status_pill(ui, "UPDATE", ACCENT);
                                }
                            });
                            ui.add_space(10.0);
                            ui.label(RichText::new(&mod_entry.category).size(9.0).color(MUTED));
                            ui.add_space(12.0);
                            ui.horizontal(|ui| {
                                let label = if mod_entry.enabled { "●  Выключить" } else { "○  Включить" };
                                let button = if mod_entry.enabled { secondary_button(label) } else { primary_button(label) };
                                if ui.add_sized([width - 100.0, 33.0], button).clicked() {
                                    actions.push(Action::ToggleMod(mod_entry.id));
                                }
                                if ui.add_sized([70.0, 33.0], subtle_button("Детали")).clicked() {
                                    actions.push(Action::SelectMod(mod_entry.id));
                                }
                            });
                        });
                    ui.add_space(10.0);
                }
            });
            ui.add_space(10.0);
        }
    }

    fn draw_updates_page(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let updates: Vec<(String, ModEntry, Uuid)> = self.library.games.iter().flat_map(|g| {
            g.mods.iter().filter(|m| m.update_available).map(move |m| (g.name.clone(), m.clone(), g.id))
        }).collect();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} обновлений ожидают установки", updates.len())).size(12.0).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(primary_button("↻  Проверить сейчас")).clicked() {
                    actions.push(Action::CheckUpdates);
                }
            });
        });
        ui.add_space(16.0);
        if updates.is_empty() {
            empty_state(ui, "Всё актуально", "Здесь появятся новые версии модов, для которых доступно автоматическое отслеживание GitHub Releases.");
            return;
        }
        for (game_name, mod_entry, game_id) in updates {
            Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(14)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        game_cover(ui, &game_name, 42.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&mod_entry.name).size(13.0).strong().color(TEXT));
                            ui.label(RichText::new(format!("{game_name}  ·  {} → {}", mod_entry.version, mod_entry.latest_version.clone().unwrap_or_else(|| "новая версия".to_owned()))).size(10.0).color(MUTED));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(primary_button("↓  Обновить")).clicked() {
                                actions.push(Action::SelectGame(game_id));
                                actions.push(Action::UpdateMod(mod_entry.id));
                            }
                        });
                    });
                });
            ui.add_space(8.0);
        }
    }

    fn draw_settings_page(&mut self, ui: &mut egui::Ui) {
        Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(18)).show(ui, |ui| {
                ui.label(RichText::new("Pristal-STEAM").size(18.0).strong().color(TEXT));
                ui.label(RichText::new(format!("Версия {APP_VERSION} · Windows x64")).size(11.0).color(MUTED));
                ui.add_space(14.0);
                detail_line(ui, "Папка данных", &app_dir().unwrap_or_default().to_string_lossy());
                detail_line(ui, "Формат архивов", "ZIP");
                detail_line(ui, "Поддержка источников", "GitHub, Google Drive, Яндекс Диск, HTTP(S)");
                ui.add_space(10.0);
                ui.label(RichText::new("Безопасность установки").size(13.0).strong().color(TEXT));
                ui.label(RichText::new("Перед установкой проверяются пути внутри ZIP. Исходные файлы игры сохраняются в резервную копию. При конфликте двух активных модов установка блокируется. Если файл был изменён после включения мода, выключение не перезаписывает эти изменения.").size(11.0).color(MUTED));
            });
    }

    fn draw_dialogs(&mut self, ctx: &egui::Context) {
        if self.show_add_game {
            let mut open = self.show_add_game;
            egui::Window::new("Добавить игру")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(430.0)
                .show(ctx, |ui| {
                    ui.label(RichText::new("Создай отдельную библиотеку модов для игры.").size(11.0).color(MUTED));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Название игры").size(10.0).color(MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.new_game_name).hint_text("Например, Cyberpunk 2077"));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Папка установленной игры").size(10.0).color(MUTED));
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.new_game_path).desired_width(300.0).hint_text("Путь к папке игры"));
                        if ui.button("Обзор…").clicked() {
                            if let Some(path) = rfd::FileDialog::new().set_title("Выбери папку игры").pick_folder() {
                                self.new_game_path = path.to_string_lossy().to_string();
                                if self.new_game_name.trim().is_empty() {
                                    self.new_game_name = path.file_name().and_then(|x| x.to_str()).unwrap_or("Новая игра").to_owned();
                                }
                            }
                        }
                    });
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary_button("Добавить игру")).clicked() {
                            self.add_game();
                        }
                        if ui.button("Отмена").clicked() {
                            self.show_add_game = false;
                        }
                    });
                });
            self.show_add_game = open && self.show_add_game;
        }

        if self.show_add_mod {
            let mut open = self.show_add_mod;
            egui::Window::new("Добавить модификацию")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(480.0)
                .show(ctx, |ui| {
                    ui.label(RichText::new("Ссылка на ZIP, GitHub-репозиторий или публичный файл в облаке.").size(11.0).color(MUTED));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Ссылка на источник").size(10.0).color(MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.new_mod_url).desired_width(430.0).hint_text("https://github.com/author/mod"));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Название (необязательно)").size(10.0).color(MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.new_mod_name).desired_width(430.0).hint_text("Автоматически из ссылки"));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Категория").size(10.0).color(MUTED));
                    egui::ComboBox::from_id_salt("new_mod_category")
                        .selected_text(&self.new_mod_category)
                        .show_ui(ui, |ui| {
                            for cat in ["Геймплей", "Графика", "Звук", "Интерфейс", "Другое"] {
                                ui.selectable_value(&mut self.new_mod_category, cat.to_owned(), cat);
                            }
                        });
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!self.busy, primary_button("↓  Скачать и добавить")).clicked() {
                            self.add_mod_from_url();
                        }
                        if ui.button("Отмена").clicked() {
                            self.show_add_mod = false;
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new("Локальный ZIP можно добавить кнопкой «Импорт ZIP» в главном окне.").size(9.0).color(MUTED));
                });
            self.show_add_mod = open && self.show_add_mod;
        }

        if self.show_steam_picker {
            let mut open = self.show_steam_picker;
            egui::Window::new("Найденные игры Steam")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_size([560.0, 430.0])
                .show(ctx, |ui| {
                    ui.label(RichText::new("Найденные папки в steamapps/common. Выбери игру, чтобы добавить её в библиотеку.").size(11.0).color(MUTED));
                    ui.add_space(10.0);
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for (index, (name, path)) in self.steam_candidates.iter().enumerate() {
                            let selected = self.selected_steam_candidate == Some(index);
                            if ui.selectable_label(selected, format!("{name}  —  {path}")).clicked() {
                                self.selected_steam_candidate = Some(index);
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(self.selected_steam_candidate.is_some(), primary_button("Добавить выбранную")).clicked() {
                            if let Some(index) = self.selected_steam_candidate {
                                if let Some((name, path)) = self.steam_candidates.get(index).cloned() {
                                    if !self.library.games.iter().any(|g| g.path.eq_ignore_ascii_case(&path)) {
                                        let game = Game { id: Uuid::new_v4(), name: name.clone(), path, mods: Vec::new() };
                                        self.selected_game = Some(game.id);
                                        self.library.games.push(game);
                                        self.save();
                                        self.set_status(format!("Игра «{name}» добавлена."), false);
                                    }
                                }
                            }
                            self.show_steam_picker = false;
                        }
                        if ui.button("Закрыть").clicked() {
                            self.show_steam_picker = false;
                        }
                    });
                });
            self.show_steam_picker = open && self.show_steam_picker;
        }
    }

    fn process_action(&mut self, action: Action) {
        match action {
            Action::OpenAddGame => self.show_add_game = true,
            Action::OpenAddMod => {
                if self.selected_game.is_some() {
                    self.show_add_mod = true;
                } else {
                    self.set_status("Сначала добавь игру.", true);
                }
            }
            Action::ImportMod => self.import_mod_file(),
            Action::SelectGame(id) => {
                self.selected_game = Some(id);
                self.selected_mod = None;
                self.search.clear();
            }
            Action::SelectMod(id) => self.selected_mod = Some(id),
            Action::ToggleMod(id) => self.toggle_mod(id),
            Action::CheckUpdates => self.check_updates(),
            Action::UpdateMod(id) => self.update_mod(id),
            Action::Navigate(page) => self.page = page,
        }
    }
}

impl eframe::App for PristalApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut actions = Vec::new();
        self.draw_sidebar(ctx, &mut actions);
        if self.details_open && matches!(self.page, Page::Dashboard | Page::Mods) {
            self.draw_details(ctx);
        }
        self.draw_central(ctx, &mut actions);
        egui::TopBottomPanel::bottom("status_bar")
            .frame(Frame::new().fill(SIDEBAR).inner_margin(Margin::symmetric(16, 7)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let dot = if self.status_error { RED } else { TEAL };
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.5, dot);
                    ui.label(RichText::new(&self.status).size(10.0).color(if self.status_error { RED } else { MUTED }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{APP_NAME}  ·  v{APP_VERSION}")).size(9.0).color(MUTED));
                    });
                });
            });
        self.draw_dialogs(ctx);
        for action in actions {
            self.process_action(action);
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1120.0, 720.0])
            .with_title(APP_NAME),
        ..Default::default()
    };
    eframe::run_native(APP_NAME, options, Box::new(|cc| {
        setup_theme(&cc.egui_ctx);
        Ok(Box::new(PristalApp::new()))
    }))
}

fn setup_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(10, 14, 22);
    visuals.faint_bg_color = PANEL_ALT;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = Color32::from_rgb(68, 66, 145);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, MUTED);
    visuals.widgets.inactive.bg_fill = PANEL_ALT;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(42, 50, 72);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.window_stroke = Stroke::new(1.0, LINE);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(10.0, 9.0);
        style.visuals.window_corner_radius = CornerRadius::same(14);
    });
}

fn sidebar_button(ui: &mut egui::Ui, icon: &str, label: &str, selected: bool, action: impl FnOnce()) {
    let fill = if selected { Color32::from_rgb(43, 43, 83) } else { Color32::TRANSPARENT };
    let stroke = if selected { Stroke::new(1.0, Color32::from_rgb(80, 77, 165)) } else { Stroke::NONE };
    let text_color = if selected { TEXT } else { MUTED };
    let response = ui.add_sized(
        [ui.available_width(), 39.0],
        egui::Button::new(RichText::new(format!("{icon}    {label}")).size(12.0).color(text_color))
            .fill(fill).stroke(stroke).corner_radius(CornerRadius::same(9)),
    );
    if response.clicked() { action(); }
}

fn primary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).size(11.0).strong().color(Color32::WHITE))
        .fill(ACCENT).stroke(Stroke::new(1.0, Color32::from_rgb(143, 138, 255)))
        .corner_radius(CornerRadius::same(9))
}
fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).size(11.0).color(TEXT))
        .fill(PANEL_ALT).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(9))
}
fn subtle_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).size(10.0).color(MUTED))
        .fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(9))
}

fn status_pill(ui: &mut egui::Ui, text: &str, tint: Color32) {
    let fill = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 28);
    Frame::new().fill(fill).stroke(Stroke::new(0.7, Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 110)))
        .corner_radius(CornerRadius::same(5)).inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(8.0).strong().color(tint));
        });
}
fn detail_line(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(10.0).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).size(10.0).color(TEXT));
        });
    });
    ui.add_space(5.0);
}
fn metric_card(ui: &mut egui::Ui, title: &str, value: &str, subtitle: &str, tint: Color32) {
    Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(13)).show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 16.0) / 3.0);
            ui.label(RichText::new(title).size(8.5).strong().color(MUTED));
            ui.add_space(3.0);
            ui.label(RichText::new(value).size(24.0).strong().color(tint));
            ui.label(RichText::new(subtitle).size(9.0).color(MUTED));
        });
}
fn game_cover(ui: &mut egui::Ui, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(10), PANEL_ALT);
    let initials: String = name.split_whitespace().take(2).filter_map(|s| s.chars().next()).collect();
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, initials, FontId::proportional(size * 0.30), ACCENT);
}
fn category_icon(category: &str) -> &'static str {
    match category {
        "Геймплей" => "⚔",
        "Графика" => "◈",
        "Звук" => "♫",
        "Интерфейс" => "▦",
        _ => "◇",
    }
}
fn source_label(source: &str) -> &'static str {
    if source.is_empty() { "Локальный ZIP" }
    else if source.contains("github.com") { "GitHub" }
    else if source.contains("drive.google.com") { "Google Drive" }
    else if source.contains("disk.yandex") || source.contains("yadi.sk") { "Яндекс Диск" }
    else { "Веб-ссылка" }
}
fn empty_state(ui: &mut egui::Ui, title: &str, description: &str) {
    ui.add_space(28.0);
    Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(28)).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(58.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 28.0, PANEL_ALT);
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "◇", FontId::proportional(27.0), ACCENT);
                ui.add_space(12.0);
                ui.label(RichText::new(title).size(16.0).strong().color(TEXT));
                ui.label(RichText::new(description).size(11.0).color(MUTED));
            });
        });
    ui.add_space(20.0);
}

fn app_dir() -> Result<PathBuf> {
    let base = dirs::data_local_dir().or_else(dirs::data_dir).context("Не удалось определить папку пользовательских данных")?;
    let dir = base.join(APP_NAME);
    fs::create_dir_all(&dir)?;
    fs::create_dir_all(dir.join("archives"))?;
    fs::create_dir_all(dir.join("backups"))?;
    Ok(dir)
}
fn library_file() -> Result<PathBuf> {
    Ok(app_dir()?.join("library.json"))
}
fn load_library() -> Result<LibraryData> {
    let path = library_file()?;
    if !path.exists() {
        return Ok(LibraryData::default());
    }
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text).unwrap_or_default())
}
fn save_library(library: &LibraryData) -> Result<()> {
    let path = library_file()?;
    fs::write(&path, serde_json::to_vec_pretty(library)?)?;
    Ok(())
}

fn validate_zip(bytes: &[u8]) -> Result<()> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor).context("Файл не является корректным ZIP-архивом")?;
    if archive.len() == 0 {
        bail!("архив пустой");
    }
    let mut total_size = 0u64;
    let mut file_count = 0usize;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_dir() { continue; }
        safe_zip_path(entry.name())?;
        if entry.is_symlink() {
            bail!("архив содержит символическую ссылку");
        }
        total_size = total_size.saturating_add(entry.size());
        file_count += 1;
        if total_size > MAX_UNPACKED_BYTES {
            bail!("распакованный размер архива превышает 2 ГБ");
        }
    }
    if file_count == 0 {
        bail!("в архиве нет файлов");
    }
    Ok(())
}
fn safe_zip_path(name: &str) -> Result<PathBuf> {
    // ZIP files created on Windows commonly use backslashes in entry names.
    // Normalize both separators before validating traversal and absolute paths.
    let normalized = name.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains(':')
        || normalized.contains('\0')
    {
        bail!("в архиве обнаружен небезопасный путь: {name}");
    }

    let path = Path::new(&normalized);
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            _ => bail!("в архиве обнаружен выход за пределы папки игры: {name}"),
        }
    }
    if clean.as_os_str().is_empty() {
        bail!("пустой путь в ZIP");
    }
    Ok(clean)
}
fn relative_string(path: &Path) -> String {
    path.components().filter_map(|c| match c {
        Component::Normal(p) => p.to_str(),
        _ => None,
    }).collect::<Vec<_>>().join("/")
}
fn sha256(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}
fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
fn ensure_no_symlink_parents(root: &Path, relative: &Path) -> Result<()> {
    let mut current = root.to_path_buf();
    let components: Vec<_> = relative.components().collect();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        if let Component::Normal(part) = component {
            current.push(part);
            if let Ok(metadata) = fs::symlink_metadata(&current) {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    bail!("папка установки содержит ссылку или неожиданный объект: {}", current.display());
                }
            }
        }
    }
    let target = root.join(relative);
    if let Ok(metadata) = fs::symlink_metadata(&target) {
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!("путь установки уже занят небезопасным объектом: {}", target.display());
        }
    }
    Ok(())
}

fn install_mod_files(game_dir: &Path, mod_id: Uuid, archive_path: &Path, other_mods: &[ModEntry]) -> Result<Vec<InstalledFile>> {
    if !game_dir.is_dir() {
        bail!("папка игры не найдена: {}", game_dir.display());
    }
    let file = File::open(archive_path).context("Не найден скачанный архив мода")?;
    let mut archive = ZipArchive::new(file).context("Повреждён ZIP-архив")?;
    let mut payloads: Vec<(PathBuf, String, Vec<u8>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() { continue; }
        if entry.is_symlink() { bail!("ZIP содержит символическую ссылку"); }
        let relative = safe_zip_path(entry.name())?;
        let key = relative_string(&relative).to_lowercase();
        if !seen.insert(key.clone()) {
            bail!("в архиве повторяется файл: {key}");
        }
        if other_mods.iter().filter(|m| m.enabled).any(|m| m.installed_files.iter().any(|f| f.relative_path.to_lowercase() == key)) {
            bail!("конфликт: другой включённый мод уже устанавливает {}", relative.display());
        }
        total = total.saturating_add(entry.size());
        if total > MAX_UNPACKED_BYTES { bail!("архив превышает лимит распаковки"); }
        let mut contents = Vec::with_capacity(entry.size().min(64 * 1024 * 1024) as usize);
        entry.read_to_end(&mut contents)?;
        payloads.push((relative.clone(), relative_string(&relative), contents));
    }

    let root = game_dir.canonicalize().context("Не удалось открыть папку игры")?;
    let mut installed = Vec::new();
    for (relative, relative_text, contents) in payloads {
        ensure_no_symlink_parents(&root, &relative)?;
        let destination = root.join(&relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let backup_path = if destination.exists() {
            let backup = app_dir()?.join("backups").join(mod_id.to_string()).join(&relative);
            if let Some(parent) = backup.parent() { fs::create_dir_all(parent)?; }
            fs::copy(&destination, &backup).context("Не удалось сохранить исходный файл игры")?;
            Some(backup.to_string_lossy().to_string())
        } else {
            None
        };
        if let Err(error) = fs::write(&destination, &contents) {
            // Best-effort rollback of files already touched in this install.
            for previous in installed.iter().rev() {
                let previous: &InstalledFile = previous;
                let target = root.join(previous.relative_path.replace('/', std::path::MAIN_SEPARATOR_STR));
                if let Some(backup) = &previous.backup_path {
                    let _ = fs::copy(backup, &target);
                } else {
                    let _ = fs::remove_file(&target);
                }
            }
            return Err(error).context("Не удалось записать файл мода");
        }
        installed.push(InstalledFile {
            relative_path: relative_text,
            installed_hash: sha256(&contents),
            backup_path,
        });
    }
    Ok(installed)
}

fn disable_mod_files(game_dir: &Path, installed: &[InstalledFile]) -> Result<()> {
    let root = game_dir.canonicalize().context("Папка игры не найдена")?;
    // Check every file first: never overwrite user changes when turning a mod off.
    for file in installed {
        let relative = safe_zip_path(&file.relative_path)?;
        ensure_no_symlink_parents(&root, &relative)?;
        let destination = root.join(&relative);
        let current = fs::read(&destination).with_context(|| format!("Не найден файл мода: {}", destination.display()))?;
        if sha256(&current) != file.installed_hash {
            bail!("файл был изменён после установки мода: {}. Он оставлен без изменений.", file.relative_path);
        }
        if let Some(backup) = &file.backup_path {
            if !Path::new(backup).is_file() {
                bail!("не найдена резервная копия: {backup}");
            }
        }
    }
    for file in installed {
        let relative = safe_zip_path(&file.relative_path)?;
        let destination = root.join(&relative);
        if let Some(backup) = &file.backup_path {
            let backup_path = PathBuf::from(backup);
            if !backup_path.is_file() {
                bail!("не найдена резервная копия: {}", backup_path.display());
            }
            fs::copy(&backup_path, &destination).context("Не удалось восстановить исходный файл")?;
            let _ = fs::remove_file(backup_path);
        } else {
            fs::remove_file(&destination).context("Не удалось удалить файл мода")?;
        }
    }
    Ok(())
}

fn guess_mod_name(source: &str) -> String {
    if let Ok(url) = Url::parse(source) {
        let parts: Vec<&str> = url.path_segments().map(|x| x.collect()).unwrap_or_default();
        if url.host_str() == Some("github.com") && parts.len() >= 2 {
            return parts[1].trim_end_matches(".git").to_owned();
        }
        if let Some(last) = parts.last() {
            let clean = last.trim_end_matches(".zip");
            if !clean.is_empty() { return clean.to_owned(); }
        }
    }
    "Новый мод".to_owned()
}

fn github_owner_repo(source: &str) -> Option<(String, String)> {
    let url = Url::parse(source).ok()?;
    if url.host_str()? != "github.com" { return None; }
    let mut parts = url.path_segments()?;
    let owner = parts.next()?.to_owned();
    let repo = parts.next()?.trim_end_matches(".git").to_owned();
    if owner.is_empty() || repo.is_empty() { None } else { Some((owner, repo)) }
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
    zipball_url: Option<String>,
}
#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}
#[derive(Deserialize)]
struct GitHubRepo {
    default_branch: String,
}

fn http_client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("Pristal-STEAM/0.1.0")
        .timeout(std::time::Duration::from_secs(180))
        .build()?)
}
fn latest_github_release(owner: &str, repo: &str) -> Result<Option<String>> {
    let client = http_client()?;
    let response = client.get(format!("https://api.github.com/repos/{owner}/{repo}/releases/latest")).send()?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        bail!("GitHub вернул статус {}", response.status());
    }
    let release: GitHubRelease = response.json()?;
    Ok(Some(release.tag_name))
}

fn download_mod_source(source: &str) -> Result<(Vec<u8>, Option<String>)> {
    let parsed = Url::parse(source).context("Неверная ссылка")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("разрешены только HTTP(S)-ссылки");
    }
    let client = http_client()?;
    let (download_url, version) = if let Some((owner, repo)) = github_owner_repo(source) {
        let release_response = client.get(format!("https://api.github.com/repos/{owner}/{repo}/releases/latest")).send()?;
        if release_response.status().is_success() {
            let release: GitHubRelease = release_response.json()?;
            let asset = release.assets.iter().find(|a| a.name.to_lowercase().ends_with(".zip"));
            (asset.map(|a| a.browser_download_url.clone()).or(release.zipball_url).unwrap_or_else(|| format!("https://github.com/{owner}/{repo}/archive/refs/heads/main.zip")), Some(release.tag_name))
        } else if release_response.status() == reqwest::StatusCode::NOT_FOUND {
            let repo_info: GitHubRepo = client.get(format!("https://api.github.com/repos/{owner}/{repo}")).send()?.error_for_status()?.json()?;
            (format!("https://api.github.com/repos/{owner}/{repo}/zipball/{}", repo_info.default_branch), Some(format!("branch:{}", repo_info.default_branch)))
        } else {
            bail!("GitHub вернул статус {}", release_response.status());
        }
    } else if parsed.host_str() == Some("drive.google.com") || parsed.host_str() == Some("drive.usercontent.google.com") {
        let file_id = google_drive_file_id(&parsed).context("Не удалось распознать ID файла Google Drive")?;
        (format!("https://drive.usercontent.google.com/download?id={file_id}&export=download&confirm=t"), None)
    } else if parsed.host_str() == Some("disk.yandex.ru") || parsed.host_str() == Some("yadi.sk") {
        let response: serde_json::Value = client.get("https://cloud-api.yandex.net/v1/disk/public/resources/download")
            .query(&[("public_key", source)]).send()?.error_for_status()?.json()?;
        let href = response.get("href").and_then(|v| v.as_str()).context("Яндекс Диск не вернул прямую ссылку")?;
        (href.to_owned(), None)
    } else {
        (source.to_owned(), None)
    };

    let response = client.get(&download_url).send()?.error_for_status()?;
    if let Some(length) = response.content_length() {
        if length > MAX_ARCHIVE_BYTES {
            bail!("файл больше 512 МБ");
        }
    }
    let content_type = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    let bytes = response.bytes()?.to_vec();
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        bail!("файл больше 512 МБ");
    }
    if content_type.contains("text/html") || bytes.starts_with(b"<!DOCTYPE html") || bytes.starts_with(b"<html") {
        bail!("ссылка открывает веб-страницу, а не ZIP-файл. Проверь публичный доступ к архиву.");
    }
    Ok((bytes, version))
}

fn google_drive_file_id(url: &Url) -> Option<String> {
    let segments: Vec<&str> = url.path_segments()?.collect();
    if let Some(index) = segments.iter().position(|s| *s == "d") {
        return segments.get(index + 1).map(|s| (*s).to_owned());
    }
    url.query_pairs().find(|(k, _)| k == "id").map(|(_, v)| v.into_owned())
}

#[cfg(target_os = "windows")]
fn steam_registry_roots() -> Vec<PathBuf> {
    use std::process::Command;

    let keys = [
        ("HKCU\\Software\\Valve\\Steam", "SteamPath"),
        ("HKLM\\SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath"),
        ("HKLM\\SOFTWARE\\Valve\\Steam", "InstallPath"),
    ];
    let mut roots = Vec::new();
    for (key, value_name) in keys {
        let output = Command::new("reg")
            .args(["query", key, "/v", value_name])
            .output();
        let Ok(output) = output else { continue; };
        if !output.status.success() { continue; }
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if line.contains(value_name) {
                if let Some((_, value)) = line.split_once("REG_SZ") {
                    let path = value.trim();
                    if !path.is_empty() {
                        roots.push(PathBuf::from(path.replace("\\\\", "\\")));
                    }
                }
            }
        }
    }
    roots
}

#[cfg(not(target_os = "windows"))]
fn steam_registry_roots() -> Vec<PathBuf> {
    Vec::new()
}

fn vdf_string_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let pieces: Vec<&str> = line.split('"').collect();
        if pieces.len() >= 4 && pieces[1] == key {
            let value = pieces[3].trim();
            if !value.is_empty() {
                return Some(value.replace("\\\\", "\\"));
            }
        }
    }
    None
}

fn discover_steam_games() -> Vec<(String, String)> {
    let mut roots = steam_registry_roots();
    if let Some(path) = std::env::var_os("STEAM_PATH") {
        roots.push(PathBuf::from(path));
    }
    if let Some(path) = std::env::var_os("PROGRAMFILES(X86)") {
        roots.push(PathBuf::from(path).join("Steam"));
    }
    if let Some(path) = std::env::var_os("PROGRAMFILES") {
        roots.push(PathBuf::from(path).join("Steam"));
    }
    if let Some(path) = dirs::home_dir() {
        roots.push(path.join(".steam").join("steam"));
        roots.push(path.join(".local").join("share").join("Steam"));
    }

    let mut libraries = Vec::new();
    for root in roots {
        if root.join("steamapps").is_dir() {
            libraries.push(root.clone());
        }
        let vdf_path = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(vdf_path) {
            for line in text.lines() {
                if let Some(path) = vdf_string_value(line, "path") {
                    let library = PathBuf::from(path);
                    if library.join("steamapps").is_dir() {
                        libraries.push(library);
                    }
                }
            }
        }
    }

    let mut unique_libraries = Vec::new();
    let mut seen_libraries = std::collections::HashSet::new();
    for library in libraries {
        let normalized = library.canonicalize().unwrap_or(library);
        let key = normalized.to_string_lossy().to_lowercase();
        if seen_libraries.insert(key) {
            unique_libraries.push(normalized);
        }
    }

    let mut games = Vec::new();
    let mut seen_games = std::collections::HashSet::new();
    for library in unique_libraries {
        let steamapps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else { continue; };
        for entry in entries.flatten() {
            let manifest_path = entry.path();
            let filename = entry.file_name().to_string_lossy().to_string();
            if !filename.starts_with("appmanifest_") || manifest_path.extension().and_then(|x| x.to_str()) != Some("acf") {
                continue;
            }
            let Ok(manifest) = fs::read_to_string(&manifest_path) else { continue; };
            let Some(install_dir) = vdf_string_value(&manifest, "installdir") else { continue; };
            let install_path = steamapps.join("common").join(&install_dir);
            if !install_path.is_dir() {
                continue;
            }
            let name = vdf_string_value(&manifest, "name").unwrap_or(install_dir);
            let canonical = install_path.canonicalize().unwrap_or(install_path);
            let path_text = canonical.to_string_lossy().to_string();
            let key = path_text.to_lowercase();
            if seen_games.insert(key) {
                games.push((name, path_text));
            }
        }
    }
    games.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    games
}
