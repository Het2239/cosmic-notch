//! The Control tab (plan.md 2.6): the control center that replaces the
//! right side of COSMIC's top bar.
//!
//! ```text
//! Control Center      🔋 Fri 18 Dec 2026      21:19              ▮▮▮
//! ┌──┐ ┌──┐ [ ✈ Airplane ] [ ◉ Wi-Fi     ] [ ◉ Bluetooth ]
//! │  │ │  │ [ ☾ Quiet    ] [ ▣ Song   ⏸  ] [ 🔒 ][ ⛶ ][ ⏻ ]
//! └☀─┘ └🔊┘                 • ━
//! ```
//!
//! Page 2 (dots or side arrows): power mode, sound output, battery,
//! settings. Tapping a tile's text opens its list (Wi-Fi networks,
//! Bluetooth devices, outputs) in place of the grid; the power button
//! opens suspend / restart / log out / shut down.
//!
//! State arrives from the `system` backends; changes go back as commands.
//! Do Not Disturb is a COSMIC config file, read and written here.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::{self, Config, OpenOn, Style};
use crate::media::{self, MediaState, Status};
use crate::system::power::Action;
use crate::system::{Command, Update, bluetooth, dnd, keyboard, network, power, sound, tray, workspaces};
use crate::ui::icons::{battery_icon, battery_text, network_look, profile_look, volume_icon, wifi_icon};
use crate::ui::views::bars::Bars;
use crate::ui::views::status::WorkspaceDots;
use crate::ui::views::tray::TrayPages;
use crate::ui::views::vslider::VSlider;

/// After the user moves a slider, ignore incoming values this long so it
/// doesn't jump back while the system catches up.
const SLIDER_HOLD: Duration = Duration::from_millis(900);
/// How long a "tap again" confirmation stays armed.
const CONFIRM: Duration = Duration::from_secs(4);
/// Told when the monitor page shows (true) or goes (false).
type OnShown = Box<dyn Fn(bool)>;

/// Grid pages you can flip between with the dots and arrows.
const PAGES: [&str; 5] = ["main", "more", "stats", "apps", "notch"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    Wifi,
    Bluetooth,
    Outputs,
}

pub struct ControlView {
    pub root: gtk::Box,
    cmd: UnboundedSender<Command>,
    media_cmd: UnboundedSender<media::Command>,
    on_resize: Box<dyn Fn()>,
    /// Closes the notch (before a screenshot).
    on_close: Box<dyn Fn()>,
    /// Itself, for closures that outlive a call (timers, list rows).
    me: RefCell<Weak<ControlView>>,

    // header
    battery_icon: gtk::Image,
    date_label: gtk::Label,
    weather: gtk::Box,
    weather_icon: gtk::Image,
    weather_label: gtk::Label,
    time_label: gtk::Label,
    bars: Bars,
    ws_dots: Rc<WorkspaceDots>,
    military: Cell<bool>,

    // sliders
    brightness: VSlider,
    volume: VSlider,
    brightness_touched: Cell<Option<Instant>>,
    volume_touched: Cell<Option<Instant>>,

    // pages
    pages: gtk::Stack,
    page: Cell<usize>,
    dots: Vec<gtk::Button>,
    dots_row: gtk::Box,
    prev: gtk::Button,
    next: gtk::Button,

    // page 1
    airplane: Tile,
    wifi: Tile,
    bt: Tile,
    quiet: Tile,
    media_art: gtk::Image,
    media_title: gtk::Label,
    media_artist: gtk::Label,
    media_play: gtk::Button,

    // page 2
    profile: Tile,
    output: Tile,
    battery_tile: Tile,
    tiling: Tile,
    keyboard: Tile,

    // list page
    list_title: gtk::Label,
    list_switch: gtk::Switch,
    list: gtk::ListBox,
    list_kind: Cell<Option<List>>,
    pw_row: gtk::Box,
    pw_entry: gtk::PasswordEntry,
    pw_ssid: RefCell<Option<String>>,

    // power page
    power_buttons: Vec<(Action, gtk::Button, gtk::Label, &'static str)>,
    armed: Cell<Option<(Action, Instant)>>,

    status: gtk::Label,
    status_timer: RefCell<Option<glib::SourceId>>,
    /// Set while values are pushed into widgets, so their handlers don't
    /// send them back as commands.
    updating: Cell<bool>,

    sound: RefCell<sound::State>,
    net: RefCell<network::State>,
    bt_state: RefCell<bluetooth::State>,
    power_state: RefCell<power::State>,
    dnd_on: Cell<bool>,
    /// Bluetooth was on when airplane mode started (restored after).
    bt_before_airplane: Cell<bool>,
    ws_cmd: UnboundedSender<workspaces::Command>,
    /// Page 3 and the app menus.
    tray: Rc<TrayPages>,
    // page 4: the notch's own settings
    top_bar: Tile,
    window_space: Tile,
    style_tile: Tile,
    open_on_tile: Tile,
    lyrics_tile: Tile,
    config_tile: Tile,
    /// Tab on/off chips (name, chip).
    tab_chips: Vec<(&'static str, gtk::ToggleButton)>,
    /// Chips are being set from the config, not clicked.
    setting_chips: Cell<bool>,
    cfg: RefCell<Config>,
    /// The workspaces of the notch's monitor.
    workspaces: RefCell<Option<workspaces::Group>>,
    /// Do Not Disturb and keyboard layout files.
    monitors: RefCell<Vec<gio::FileMonitor>>,
    /// The system monitor page, and who to tell when it shows or hides.
    monitor: super::monitor::MonitorPage,
    on_monitor: RefCell<Option<OnShown>>,
    monitor_shown: Cell<bool>,
    /// The camera mirror sub-page.
    camera: Rc<super::camera::CameraPage>,
}

/// A tile: a round icon button and a text area. Wi-Fi and Bluetooth toggle
/// with the icon and open their list with the text; others do one thing
/// with both.
struct Tile {
    root: gtk::Box,
    circle: gtk::Button,
    body: gtk::Button,
    icon: gtk::Image,
    subtitle: gtk::Label,
}

impl Tile {
    fn new(icon: &str, title: &str) -> Self {
        let icon = gtk::Image::from_icon_name(icon);
        icon.set_pixel_size(18);
        let circle = gtk::Button::new();
        circle.set_child(Some(&icon));
        circle.add_css_class("cc-circle");
        circle.set_valign(gtk::Align::Center);
        circle.set_focus_on_click(false);
        let title_l = gtk::Label::new(Some(title));
        title_l.add_css_class("cc-tile-title");
        title_l.set_xalign(0.0);
        title_l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("cc-tile-sub");
        subtitle.set_xalign(0.0);
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_valign(gtk::Align::Center);
        text.append(&title_l);
        text.append(&subtitle);
        let body = gtk::Button::new();
        body.set_child(Some(&text));
        body.add_css_class("cc-tile-body");
        body.set_hexpand(true);
        body.set_focus_on_click(false);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.add_css_class("cc-tile");
        root.append(&circle);
        root.append(&body);
        Self { root, circle, body, icon, subtitle }
    }

    fn set(&self, on: bool, icon: &str, subtitle: &str) {
        if on {
            self.root.add_css_class("on");
        } else {
            self.root.remove_css_class("on");
        }
        self.icon.set_icon_name(Some(icon));
        self.subtitle.set_label(subtitle);
    }
}

impl ControlView {
    pub fn new(
        cmd: UnboundedSender<Command>,
        media_cmd: UnboundedSender<media::Command>,
        ws_cmd: UnboundedSender<workspaces::Command>,
        tray_cmd: UnboundedSender<tray::Command>,
        on_resize: impl Fn() + 'static,
        on_close: impl Fn() + 'static,
    ) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("cc");

        // ---- header
        let title = gtk::Label::new(None);
        title.set_markup("Control <span foreground=\"#b9a7f2\">Center</span>");
        title.add_css_class("cc-title");
        let battery_icon = gtk::Image::from_icon_name("battery-good-symbolic");
        battery_icon.set_pixel_size(18);
        battery_icon.add_css_class("cc-battery");
        let date_label = gtk::Label::new(None);
        date_label.add_css_class("cc-date");
        let weather_icon = gtk::Image::new();
        weather_icon.set_pixel_size(18);
        weather_icon.add_css_class("cc-weather");
        let weather_label = gtk::Label::new(None);
        weather_label.add_css_class("cc-date");
        let weather = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        weather.append(&weather_icon);
        weather.append(&weather_label);
        weather.set_visible(false);
        let time_label = gtk::Label::new(None);
        time_label.add_css_class("cc-time");
        let bars = Bars::new();
        bars.set_valign(gtk::Align::Center);
        let left_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        left_spacer.set_hexpand(true);
        let right_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        right_spacer.set_hexpand(true);
        let gap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        gap.set_size_request(24, -1);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        header.append(&title);
        header.append(&left_spacer);
        header.append(&battery_icon);
        header.append(&date_label);
        header.append(&weather);
        header.append(&gap);
        header.append(&time_label);
        header.append(&right_spacer);
        // Workspaces, as COSMIC's top bar had them: click, scroll.
        let ws_dots = WorkspaceDots::new(Some(ws_cmd.clone()));
        header.append(&ws_dots.root);
        header.append(&bars);
        // Line the header up with the body, inside the arrow gutters.
        header.set_margin_start(22);
        header.set_margin_end(22);
        root.append(&header);

        // ---- sliders
        let brightness = VSlider::new("display-brightness-symbolic", "Brightness");
        let volume = VSlider::new("audio-volume-high-symbolic", "Volume · right-click to mute");

        // ---- page 1
        let airplane = Tile::new("airplane-mode-symbolic", "Airplane");
        let wifi = Tile::new("network-wireless-signal-excellent-symbolic", "Wi-Fi");
        let bt = Tile::new("bluetooth-active-symbolic", "Bluetooth");
        let quiet = Tile::new("weather-clear-night-symbolic", "Quiet");

        let media_art = gtk::Image::from_icon_name("audio-x-generic-symbolic");
        media_art.set_pixel_size(42);
        media_art.add_css_class("cc-art");
        media_art.set_overflow(gtk::Overflow::Hidden);
        media_art.set_valign(gtk::Align::Center);
        let media_title = gtk::Label::new(Some("Not playing"));
        media_title.add_css_class("cc-tile-title");
        media_title.set_xalign(0.0);
        media_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let media_artist = gtk::Label::new(None);
        media_artist.add_css_class("cc-tile-sub");
        media_artist.set_xalign(0.0);
        media_artist.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let media_text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        media_text.set_valign(gtk::Align::Center);
        media_text.set_hexpand(true);
        media_text.append(&media_title);
        media_text.append(&media_artist);
        let media_play = gtk::Button::from_icon_name("media-playback-start-symbolic");
        media_play.add_css_class("cc-play");
        media_play.set_valign(gtk::Align::Center);
        media_play.set_focus_on_click(false);
        let media_card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        media_card.add_css_class("cc-tile");
        media_card.add_css_class("cc-media");
        media_card.append(&media_art);
        media_card.append(&media_text);
        media_card.append(&media_play);

        let lock = square_button("system-lock-screen-symbolic", "Lock");
        let shot = square_button("applets-screenshooter-symbolic", "Screenshot");
        let camera_b = square_button("camera-web-symbolic", "Camera mirror");
        let power_b = square_button("system-shutdown-symbolic", "Power");
        let squares = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        squares.set_homogeneous(true);
        squares.append(&lock);
        squares.append(&shot);
        squares.append(&camera_b);
        squares.append(&power_b);

        let main = grid();
        main.attach(&airplane.root, 0, 0, 1, 1);
        main.attach(&wifi.root, 1, 0, 1, 1);
        main.attach(&bt.root, 2, 0, 1, 1);
        main.attach(&quiet.root, 0, 1, 1, 1);
        main.attach(&media_card, 1, 1, 1, 1);
        main.attach(&squares, 2, 1, 1, 1);

        // ---- page 2
        let profile = Tile::new("power-profile-balanced-symbolic", "Power");
        let output = Tile::new("audio-speakers-symbolic", "Output");
        let battery_tile = Tile::new("battery-good-symbolic", "Battery");
        let tiling = Tile::new("com.system76.CosmicAppletTiling-symbolic", "Auto-tiling");
        let keyboard = Tile::new("input-keyboard-symbolic", "Keyboard");
        let apps = square_button("view-app-grid-symbolic", "Applications");
        let overview = square_button("preferences-workspaces-symbolic", "Workspaces overview");
        let settings = square_button("preferences-system-symbolic", "Settings");
        let squares2 = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        squares2.set_homogeneous(true);
        squares2.append(&apps);
        squares2.append(&overview);
        squares2.append(&settings);
        let more = grid();
        more.attach(&profile.root, 0, 0, 1, 1);
        more.attach(&output.root, 1, 0, 1, 1);
        more.attach(&battery_tile.root, 2, 0, 1, 1);
        more.attach(&tiling.root, 0, 1, 1, 1);
        more.attach(&keyboard.root, 1, 1, 1, 1);
        more.attach(&squares2, 2, 1, 1, 1);

        // ---- list page
        let list_back = back_button();
        let list_title = gtk::Label::new(None);
        list_title.add_css_class("cc-tile-title");
        list_title.set_xalign(0.0);
        list_title.set_hexpand(true);
        let list_switch = gtk::Switch::new();
        list_switch.set_valign(gtk::Align::Center);
        let list_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        list_head.append(&list_back);
        list_head.append(&list_title);
        list_head.append(&list_switch);
        let list = gtk::ListBox::new();
        list.add_css_class("notch-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_vexpand(true);
        scroller.set_child(Some(&list));
        let pw_entry = gtk::PasswordEntry::new();
        pw_entry.set_show_peek_icon(true);
        pw_entry.set_hexpand(true);
        pw_entry.add_css_class("notch-entry");
        let pw_connect = gtk::Button::with_label("Connect");
        pw_connect.add_css_class("notch-pill-button");
        let pw_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        pw_row.append(&pw_entry);
        pw_row.append(&pw_connect);
        pw_row.set_visible(false);
        let list_page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        list_page.append(&list_head);
        list_page.append(&scroller);
        list_page.append(&pw_row);

        // ---- power page
        let power_back = back_button();
        let power_title = gtk::Label::new(Some("Power"));
        power_title.add_css_class("cc-tile-title");
        power_title.set_xalign(0.0);
        let power_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        power_head.append(&power_back);
        power_head.append(&power_title);
        let power_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        power_row.set_homogeneous(true);
        power_row.set_vexpand(true);
        let mut power_buttons = Vec::new();
        for (action, icon, label) in [
            (Action::Suspend, "system-suspend-symbolic", "Suspend"),
            (Action::Restart, "system-reboot-symbolic", "Restart"),
            (Action::LogOut, "system-log-out-symbolic", "Log out"),
            (Action::ShutDown, "system-shutdown-symbolic", "Shut down"),
        ] {
            let i = gtk::Image::from_icon_name(icon);
            i.set_pixel_size(22);
            let l = gtk::Label::new(Some(label));
            l.add_css_class("cc-tile-sub");
            let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
            b.set_valign(gtk::Align::Center);
            b.append(&i);
            b.append(&l);
            let button = gtk::Button::new();
            button.set_child(Some(&b));
            button.add_css_class("cc-power");
            button.set_focus_on_click(false);
            power_row.append(&button);
            power_buttons.push((action, button, l, label));
        }
        let power_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
        power_page.append(&power_head);
        power_page.append(&power_row);

        // ---- body: sliders + pages, arrows over the edges, dots below
        let pages = gtk::Stack::new();
        pages.set_hexpand(true);
        pages.set_transition_duration(220);
        pages.add_named(&main, Some("main"));
        pages.add_named(&more, Some("more"));
        pages.add_named(&list_page, Some("list"));
        pages.add_named(&power_page, Some("power"));
        let camera = super::camera::CameraPage::new(back_button());
        pages.add_named(&camera.root, Some("camera"));
        // ---- page 3: the system monitor
        let monitor = super::monitor::MonitorPage::new();
        pages.add_named(&monitor.root, Some("stats"));
        // ---- page 4: tray apps, and their menus
        let tray = TrayPages::new(tray_cmd);
        pages.add_named(&tray.apps, Some("apps"));
        pages.add_named(&tray.menu, Some("traymenu"));
        // ---- page 4: the notch's settings (written to config.toml)
        let top_bar = Tile::new("view-continuous-symbolic", "Top bar");
        let window_space = Tile::new("view-fullscreen-symbolic", "Windows");
        let style_tile = Tile::new("window-maximize-symbolic", "Style");
        let open_on_tile = Tile::new("input-mouse-symbolic", "Opens on");
        let lyrics_tile = Tile::new("audio-x-generic-symbolic", "Lyrics");
        let config_tile = Tile::new("text-editor-symbolic", "All settings");
        config_tile.subtitle.set_label("config.toml");
        let notch_page = grid();
        notch_page.attach(&top_bar.root, 0, 0, 1, 1);
        notch_page.attach(&window_space.root, 1, 0, 1, 1);
        notch_page.attach(&style_tile.root, 2, 0, 1, 1);
        notch_page.attach(&open_on_tile.root, 0, 1, 1, 1);
        notch_page.attach(&lyrics_tile.root, 1, 1, 1, 1);
        notch_page.attach(&config_tile.root, 2, 1, 1, 1);
        notch_page.set_vexpand(true);
        // Which tabs show.
        let tabs_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tabs_row.add_css_class("cc-tabs");
        tabs_row.set_halign(gtk::Align::Center);
        let mut tab_chips = Vec::new();
        for t in config::ALL_TABS {
            let title = match t {
                "ai" => "AI".to_string(),
                _ => { let mut c = t.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() }
            };
            let chip = gtk::ToggleButton::with_label(&title);
            chip.add_css_class("cc-tab-chip");
            chip.set_focus_on_click(false);
            chip.set_tooltip_text(Some("Show or hide this tab"));
            tabs_row.append(&chip);
            tab_chips.push((t, chip));
        }
        // Restart the notch (not the PC: that's on the power page).
        let restart_b = gtk::Button::from_icon_name("view-refresh-symbolic");
        restart_b.add_css_class("cc-tab-chip");
        restart_b.add_css_class("cc-restart");
        restart_b.set_tooltip_text(Some("Restart the notch"));
        restart_b.set_focus_on_click(false);
        restart_b.connect_clicked(|_| {
            if let Some(app) = gtk::gio::Application::default().and_downcast::<gtk::Application>() {
                crate::restart::request(&app);
            }
        });
        tabs_row.append(&restart_b);
        let notch_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        notch_box.append(&notch_page);
        notch_box.append(&tabs_row);
        pages.add_named(&notch_box, Some("notch"));
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        body.append(&brightness);
        body.append(&volume);
        body.append(&pages);
        let prev = arrow_button("go-previous-symbolic", gtk::Align::Start);
        let next = arrow_button("go-next-symbolic", gtk::Align::End);
        // Arrows sit in their own narrow gutters so they never cover a tile.
        body.set_hexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&prev);
        row.append(&body);
        row.append(&next);
        root.append(&row);

        let dots_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        dots_row.set_halign(gtk::Align::Center);
        let mut dots = Vec::new();
        for _ in PAGES {
            let d = gtk::Button::new();
            d.add_css_class("cc-dot");
            d.set_focus_on_click(false);
            dots_row.append(&d);
            dots.push(d);
        }
        root.append(&dots_row);

        let status = gtk::Label::new(None);
        status.add_css_class("notch-error");
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.set_visible(false);
        root.append(&status);

        let view = Rc::new(Self {
            root,
            cmd,
            media_cmd,
            on_resize: Box::new(on_resize),
            on_close: Box::new(on_close),
            me: RefCell::new(Weak::new()),
            battery_icon,
            date_label,
            weather,
            weather_icon,
            weather_label,
            time_label,
            bars,
            ws_dots,
            military: Cell::new(false),
            brightness,
            volume,
            brightness_touched: Cell::new(None),
            volume_touched: Cell::new(None),
            pages,
            page: Cell::new(0),
            dots,
            dots_row,
            prev,
            next,
            airplane,
            wifi,
            bt,
            quiet,
            media_art,
            media_title,
            media_artist,
            media_play,
            profile,
            output,
            battery_tile,
            tiling,
            keyboard,
            list_title,
            list_switch,
            list,
            list_kind: Cell::new(None),
            pw_row,
            pw_entry,
            pw_ssid: RefCell::new(None),
            power_buttons,
            armed: Cell::new(None),
            status,
            status_timer: RefCell::new(None),
            updating: Cell::new(false),
            sound: RefCell::default(),
            net: RefCell::default(),
            bt_state: RefCell::default(),
            power_state: RefCell::default(),
            dnd_on: Cell::new(false),
            bt_before_airplane: Cell::new(true),
            ws_cmd,
            tray,
            top_bar,
            window_space,
            style_tile,
            open_on_tile,
            lyrics_tile,
            config_tile,
            tab_chips,
            setting_chips: Cell::new(false),
            cfg: RefCell::new(Config::default()),
            workspaces: RefCell::new(None),
            monitors: RefCell::new(Vec::new()),
            monitor,
            on_monitor: RefCell::new(None),
            monitor_shown: Cell::new(false),
            camera,
        });
        view.me.replace(Rc::downgrade(&view));
        let weak = Rc::downgrade(&view);
        view.tray.connect_navigate(move |to_menu| {
            if let Some(v) = weak.upgrade() {
                let name = if to_menu { "traymenu" } else { PAGES[v.page.get()] };
                v.show_named(name, gtk::StackTransitionType::Crossfade);
            }
        });
        view.wire(&lock, &shot, &power_b, [&apps, &overview, &settings], &list_back, &power_back, &pw_connect);
        let weak = Rc::downgrade(&view);
        camera_b.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.show_named("camera", gtk::StackTransitionType::Crossfade);
            }
        });
        let weak = Rc::downgrade(&view);
        view.camera.back.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.close_subpage();
            }
        });
        view.watch_files();
        view.refresh_all();
        view.refresh_clock();
        view.set_media(&MediaState::default());
        view.show_page(0);
        view
    }

    #[allow(clippy::too_many_arguments)]
    fn wire(
        self: &Rc<Self>,
        lock: &gtk::Button,
        shot: &gtk::Button,
        power_b: &gtk::Button,
        [apps, overview, settings]: [&gtk::Button; 3],
        list_back: &gtk::Button,
        power_back: &gtk::Button,
        pw_connect: &gtk::Button,
    ) {
        let on = |w: &gtk::Button, f: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            w.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    f(&v);
                }
            });
        };
        // Toggles on the icon; lists on the text.
        on(&self.wifi.circle, |v| {
            let n = v.net.borrow().wifi_enabled;
            v.send(Command::SetWifi(!n));
        });
        on(&self.wifi.body, |v| v.open_list(List::Wifi));
        on(&self.bt.circle, |v| v.toggle_bt());
        on(&self.bt.body, |v| v.open_list(List::Bluetooth));
        for w in [&self.airplane.circle, &self.airplane.body] {
            on(w, |v| v.toggle_airplane());
        }
        for w in [&self.quiet.circle, &self.quiet.body] {
            on(w, |v| v.set_dnd(!v.dnd_on.get()));
        }
        for w in [&self.profile.circle, &self.profile.body] {
            on(w, |v| v.next_profile());
        }
        for w in [&self.output.circle, &self.output.body] {
            on(w, |v| v.open_list(List::Outputs));
        }
        on(apps, |v| v.launch(&["cosmic-app-library"], true));
        on(overview, |v| v.launch(&["cosmic-workspaces"], true));
        on(settings, |v| v.launch(&["cosmic-settings"], false));
        for w in [&self.top_bar.circle, &self.top_bar.body] {
            on(w, |v| {
                let hide = !v.cfg.borrow().desktop.hide_cosmic_panel;
                v.set_option("desktop", "hide_cosmic_panel", &hide.to_string());
            });
        }
        for w in [&self.window_space.circle, &self.window_space.body] {
            on(w, |v| {
                let reserve = !v.cfg.borrow().desktop.reserve_top;
                v.set_option("desktop", "reserve_top", &reserve.to_string());
            });
        }
        for w in [&self.style_tile.circle, &self.style_tile.body] {
            on(w, |v| {
                let next = if v.cfg.borrow().notch.style == Style::Hanging { "floating" } else { "hanging" };
                v.set_option("notch", "style", &format!("\"{next}\""));
            });
        }
        for w in [&self.open_on_tile.circle, &self.open_on_tile.body] {
            on(w, |v| {
                let next = if v.cfg.borrow().notch.open_on == OpenOn::Hover { "click" } else { "hover" };
                v.set_option("notch", "open_on", &format!("\"{next}\""));
            });
        }
        for w in [&self.lyrics_tile.circle, &self.lyrics_tile.body] {
            on(w, |v| {
                let on = !v.cfg.borrow().media.lyrics;
                v.set_option("media", "lyrics", &on.to_string());
            });
        }
        for (name, chip) in &self.tab_chips {
            let (weak, name) = (Rc::downgrade(self), *name);
            chip.connect_toggled(move |c| {
                if let Some(v) = weak.upgrade() {
                    v.toggle_tab(name, c.is_active());
                }
            });
        }
        for w in [&self.config_tile.circle, &self.config_tile.body] {
            on(w, |v| {
                let path = config::path().to_string_lossy().into_owned();
                v.launch(&["xdg-open", &path], true);
            });
        }
        for w in [&self.tiling.circle, &self.tiling.body] {
            on(w, |v| v.toggle_tiling());
        }
        for w in [&self.keyboard.circle, &self.keyboard.body] {
            on(w, |v| v.next_layout());
        }
        on(&self.media_play, |v| {
            let _ = v.media_cmd.send(media::Command::PlayPause);
        });
        on(lock, |v| v.send(Command::Power(Action::Lock)));
        on(shot, |v| v.launch(&["cosmic-screenshot"], true));
        on(power_b, |v| v.show_named("power", gtk::StackTransitionType::Crossfade));
        on(list_back, |v| v.close_subpage());
        on(power_back, |v| v.close_subpage());
        on(pw_connect, |v| v.connect_with_password());
        on(&self.prev, |v| v.show_page(v.page.get().saturating_sub(1)));
        on(&self.next, |v| v.show_page((v.page.get() + 1).min(PAGES.len() - 1)));
        for (i, d) in self.dots.iter().enumerate() {
            let weak = Rc::downgrade(self);
            d.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.show_page(i);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.pw_entry.connect_activate(move |_| {
            if let Some(v) = weak.upgrade() {
                v.connect_with_password();
            }
        });
        let weak = Rc::downgrade(self);
        self.list_switch.connect_state_set(move |_, on| {
            if let Some(v) = weak.upgrade()
                && !v.updating.get()
            {
                match v.list_kind.get() {
                    Some(List::Wifi) => v.send(Command::SetWifi(on)),
                    Some(List::Bluetooth) => {
                        if let Some(adapter) = v.bt_state.borrow().adapter.clone() {
                            v.send(Command::SetBluetooth { adapter, on });
                        }
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });

        let weak = Rc::downgrade(self);
        self.volume.connect_changed(move |x| {
            if let Some(v) = weak.upgrade() {
                v.volume_touched.set(Some(Instant::now()));
                v.volume.set_icon(volume_icon((x * 100.0) as u32, false));
                v.send(Command::SetVolume((x * 100.0).round() as u32));
            }
        });
        let mute = gtk::GestureClick::new();
        mute.set_button(gdk::BUTTON_SECONDARY);
        let weak = Rc::downgrade(self);
        mute.connect_released(move |_, _, _, _| {
            if let Some(v) = weak.upgrade() {
                let m = v.sound.borrow().muted;
                v.send(Command::SetMuted(!m));
            }
        });
        self.volume.add_controller(mute);
        let weak = Rc::downgrade(self);
        self.brightness.connect_changed(move |x| {
            if let Some(v) = weak.upgrade() {
                v.brightness_touched.set(Some(Instant::now()));
                v.send(Command::SetBrightness(x));
            }
        });

        for (action, b, ..) in &self.power_buttons {
            let (weak, action) = (Rc::downgrade(self), *action);
            b.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.power(action);
                }
            });
        }
    }

    // ---- pages -------------------------------------------------------------

    pub fn show_page(&self, i: usize) {
        let i = i.min(PAGES.len() - 1);
        let dir = if i >= self.page.get() {
            gtk::StackTransitionType::SlideLeft
        } else {
            gtk::StackTransitionType::SlideRight
        };
        self.page.set(i);
        self.show_named(PAGES[i], dir);
    }

    pub fn show_named(&self, name: &str, transition: gtk::StackTransitionType) {
        self.pages.set_transition_type(transition);
        self.pages.set_visible_child_name(name);
        let paged = PAGES.contains(&name);
        self.dots_row.set_opacity(if paged { 1.0 } else { 0.0 });
        show_arrow(&self.prev, paged && self.page.get() > 0);
        show_arrow(&self.next, paged && self.page.get() + 1 < PAGES.len());
        for (j, d) in self.dots.iter().enumerate() {
            if paged && j == self.page.get() {
                d.add_css_class("active");
            } else {
                d.remove_css_class("active");
            }
        }
        if name != "power" {
            self.disarm();
        }
        if name == "camera" {
            self.camera.start();
        } else {
            self.camera.stop();
        }
        let shown = name == "stats";
        if self.monitor_shown.replace(shown) != shown
            && let Some(f) = self.on_monitor.borrow().as_ref()
        {
            f(shown);
        }
    }

    /// `f(true)` when the system monitor page shows, `f(false)` when it goes.
    pub fn set_on_monitor(&self, f: impl Fn(bool) + 'static) {
        self.on_monitor.replace(Some(Box::new(f)));
    }

    pub fn monitor_shown(&self) -> bool {
        self.monitor_shown.get()
    }

    pub fn set_stats(&self, s: &crate::sysmon::Stats) {
        self.monitor.set(s);
    }

    fn close_subpage(&self) {
        self.list_kind.set(None);
        self.pw_row.set_visible(false);
        self.pw_ssid.replace(None);
        self.show_named(PAGES[self.page.get()], gtk::StackTransitionType::Crossfade);
    }

    /// The Control tab is no longer showing: the camera goes off, and its
    /// page with it.
    pub fn hidden(&self) {
        if self.pages.visible_child_name().as_deref() == Some("camera") {
            self.close_subpage();
        }
    }

    /// Another app has the camera (None: it's free), for the mirror page.
    pub fn set_camera_user(&self, app: Option<String>) {
        self.camera.set_in_use_by(app);
    }

    /// Back to the first page (when the notch closes).
    pub fn reset(&self) {
        self.tray.close();
        self.list_kind.set(None);
        self.pw_row.set_visible(false);
        self.page.set(0);
        self.show_named("main", gtk::StackTransitionType::None);
    }

    /// A Wi-Fi password is being entered.
    pub fn is_typing(&self) -> bool {
        self.pw_row.is_visible() && self.list_kind.get() == Some(List::Wifi)
    }

    // ---- incoming state ----------------------------------------------------

    pub fn apply(&self, u: Update) {
        match u {
            Update::Sound(s) => {
                self.sound.replace(s);
                self.refresh_sound();
            }
            Update::Network(n) => {
                self.net.replace(n);
                self.refresh_net();
            }
            Update::Bluetooth(b) => {
                self.bt_state.replace(b);
                self.refresh_net();
            }
            Update::Power(p) => {
                self.power_state.replace(p);
                self.refresh_power();
            }
            Update::Error(e) => self.show_status(&e),
        }
    }

    /// The song for the media card (and the header bars).
    pub fn set_media(&self, st: &MediaState) {
        match &st.active {
            Some(t) => {
                let title = if t.title.is_empty() { t.identity.as_str() } else { t.title.as_str() };
                self.media_title.set_label(title);
                self.media_artist.set_label(&t.artist);
                let playing = t.status == Status::Playing;
                self.media_play.set_icon_name(if playing { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
                self.media_play.set_sensitive(t.can_play_pause);
                self.bars.set_playing(playing);
                self.bars.set_visible(true);
            }
            None => {
                self.media_title.set_label("Not playing");
                self.media_artist.set_label("");
                self.media_play.set_icon_name("media-playback-start-symbolic");
                self.media_play.set_sensitive(false);
                self.bars.set_playing(false);
                self.bars.set_visible(false);
            }
        }
    }

    pub fn set_art(&self, texture: Option<&gdk::Texture>, tint: Option<gdk::RGBA>) {
        match texture {
            Some(t) => self.media_art.set_paintable(Some(t)),
            None => self.media_art.set_icon_name(Some("audio-x-generic-symbolic")),
        }
        self.bars.set_color(tint);
    }

    pub fn set_military_time(&self, on: bool) {
        self.military.set(on);
        self.refresh_clock();
    }

    /// Date and time in the header (called every second by the notch).
    /// The weather beside the date (`None` hides it).
    pub fn set_weather(&self, w: Option<&crate::weather::Weather>) {
        self.weather.set_visible(w.is_some());
        if let Some(w) = w {
            self.weather_icon.set_icon_name(Some(&w.icon()));
            self.weather_label.set_label(&w.temp_text());
            self.weather.set_tooltip_text(Some(&format!("{} · {:.0}° / {:.0}° · {}", w.describe(), w.high, w.low, w.place)));
        }
    }

    pub fn refresh_clock(&self) {
        let Ok(now) = glib::DateTime::now_local() else { return };
        let fmt = |f: &str| now.format(f).map(|s| s.to_string()).unwrap_or_default();
        self.date_label.set_label(&fmt("%A %-d %b"));
        self.time_label.set_label(&fmt(if self.military.get() { "%H:%M" } else { "%-I:%M" }));
    }

    fn refresh_all(&self) {
        self.refresh_sound();
        self.refresh_net();
        self.refresh_power();
        self.refresh_dnd();
        self.refresh_workspaces();
        self.refresh_keyboard();
    }

    /// The notch's settings, for page 4 (after every config load).
    pub fn set_config(&self, c: &Config) {
        self.cfg.replace(c.clone());
        let d = &c.desktop;
        self.top_bar.set(!d.hide_cosmic_panel, "view-continuous-symbolic", if d.hide_cosmic_panel { "Hidden" } else { "COSMIC's shown" });
        self.window_space.set(
            d.reserve_top,
            if d.reserve_top { "view-restore-symbolic" } else { "view-fullscreen-symbolic" },
            if d.reserve_top { "Below notch" } else { "Full screen" },
        );
        let floating = c.notch.style == Style::Floating;
        self.style_tile.set(floating, "window-maximize-symbolic", if floating { "Floating" } else { "Hanging" });
        let click = c.notch.open_on == OpenOn::Click;
        self.open_on_tile.set(click, "input-mouse-symbolic", if click { "Click" } else { "Hover" });
        self.lyrics_tile.set(c.media.lyrics, "audio-x-generic-symbolic", if c.media.lyrics { "On" } else { "Off" });
        self.setting_chips.set(true);
        for (name, chip) in &self.tab_chips {
            chip.set_visible(*name != "drive" || c.google.drive);
            chip.set_active(c.notch.tabs.is_empty() || c.notch.tabs.iter().any(|t| t == name));
        }
        self.setting_chips.set(false);
    }

    /// A tab chip was clicked: add or remove that tab, keeping the order.
    fn toggle_tab(&self, name: &str, on: bool) {
        if self.setting_chips.get() {
            return;
        }
        let mut tabs = self.cfg.borrow().notch.tabs.clone();
        if tabs.is_empty() {
            tabs = config::ALL_TABS.iter().map(|t| (*t).to_owned()).collect();
        }
        if on {
            if !tabs.iter().any(|t| t == name) {
                // Before the first tab that comes after it by default.
                let rank = |t: &str| config::ALL_TABS.iter().position(|x| *x == t).unwrap_or(usize::MAX);
                let at = tabs.iter().position(|t| rank(t) > rank(name)).unwrap_or(tabs.len());
                tabs.insert(at, name.to_owned());
            }
        } else {
            tabs.retain(|t| t != name);
            if tabs.is_empty() {
                // Keep at least one: undo.
                self.set_config(&self.cfg.borrow().clone());
                return;
            }
        }
        let list: Vec<String> = tabs.iter().map(|t| format!("\"{t}\"")).collect();
        self.set_option("notch", "tabs", &format!("[{}]", list.join(", ")));
    }

    /// Writes one setting; the config watcher then applies it.
    fn set_option(&self, section: &str, key: &str, value: &str) {
        if let Err(e) = config::set(section, key, value) {
            self.show_status(&e);
        }
    }

    /// Tray apps and the open app menu.
    pub fn apply_tray(&self, u: tray::Update) {
        self.tray.apply(u);
    }

    /// The workspaces of the notch's monitor (or `None` without the
    /// workspace protocol).
    pub fn set_workspaces(&self, group: Option<&workspaces::Group>) {
        self.workspaces.replace(group.cloned());
        self.refresh_workspaces();
    }

    fn active_workspace(&self) -> Option<workspaces::Workspace> {
        self.workspaces.borrow().as_ref()?.workspaces.iter().find(|w| w.active).cloned()
    }

    fn refresh_workspaces(&self) {
        self.ws_dots.set(self.workspaces.borrow().as_ref());
        match self.active_workspace().and_then(|w| w.tiling) {
            Some(on) => self.tiling.set(on, "com.system76.CosmicAppletTiling-symbolic", if on { "On for this workspace" } else { "Off" }),
            None => self.tiling.set(false, "com.system76.CosmicAppletTiling-symbolic", "Unavailable"),
        }
    }

    fn toggle_tiling(&self) {
        match self.active_workspace() {
            Some(w) if w.tiling.is_some() => {
                let on = !w.tiling.unwrap_or(false);
                let _ = self.ws_cmd.send(workspaces::Command::SetTiling(w.key, on));
            }
            _ => self.show_status("Auto-tiling isn't available here"),
        }
    }

    fn refresh_keyboard(&self) {
        let layouts = keyboard::layouts();
        let sub = match layouts.as_slice() {
            [] => "Layouts…".to_owned(),
            [one] => keyboard::label(one),
            [cur, next, ..] => format!("{} · next {}", keyboard::label(cur), keyboard::label(next)),
        };
        self.keyboard.set(false, "input-keyboard-symbolic", &sub);
    }

    /// The next layout; with only one, COSMIC's keyboard settings.
    fn next_layout(&self) {
        if keyboard::layouts().len() < 2 {
            self.launch(&["cosmic-settings", "keyboard"], false);
            return;
        }
        match keyboard::cycle() {
            Ok(()) => self.refresh_keyboard(),
            Err(e) => self.show_status(&e),
        }
    }

    fn refresh_sound(&self) {
        let s = self.sound.borrow();
        if !held(&self.volume_touched) {
            self.volume.set_value(s.volume.min(100) as f64 / 100.0);
            self.volume.set_icon(volume_icon(s.volume, s.muted));
        }
        let label = s.outputs.iter().find(|o| o.name == s.default).map(|o| o.label.clone()).unwrap_or_default();
        self.output.set(false, "audio-speakers-symbolic", &label);
        drop(s);
        if self.list_kind.get() == Some(List::Outputs) {
            self.fill_list();
        }
    }

    /// Wi-Fi, Bluetooth and airplane mode (which depends on both).
    fn refresh_net(&self) {
        {
            let (on, icon, sub) = network_look(&self.net.borrow());
            self.wifi.set(on, &icon, &sub);
        }
        {
            let b = self.bt_state.borrow();
            let connected: Vec<&bluetooth::Device> = b.devices.iter().filter(|d| d.connected).collect();
            let sub = match (b.powered, connected.as_slice()) {
                (false, _) => "Off".to_owned(),
                (true, []) => "On".to_owned(),
                (true, [one]) => one.name.clone(),
                (true, many) => format!("{} devices", many.len()),
            };
            let icon = if b.powered { "bluetooth-active-symbolic" } else { "bluetooth-disabled-symbolic" };
            self.bt.set(b.powered, icon, &sub);
        }
        let air = self.airplane_on();
        self.airplane.set(air, "airplane-mode-symbolic", if air { "On" } else { "Off" });
        match self.list_kind.get() {
            Some(List::Wifi) | Some(List::Bluetooth) => self.fill_list(),
            _ => {}
        }
    }

    fn refresh_power(&self) {
        let p = self.power_state.borrow();
        if let Some(cur) = &p.profile {
            let (icon, name) = profile_look(cur);
            self.profile.set(cur != "balanced", icon, name);
        }
        self.brightness.set_visible(p.brightness.is_some());
        if let Some(b) = p.brightness
            && !held(&self.brightness_touched)
        {
            self.brightness.set_value(b);
        }
        match &p.battery {
            Some(bat) => {
                let icon = battery_icon(bat);
                self.battery_icon.set_visible(true);
                self.battery_icon.set_icon_name(Some(&icon));
                if bat.charging || bat.full {
                    self.battery_icon.add_css_class("charging");
                } else {
                    self.battery_icon.remove_css_class("charging");
                }
                self.battery_icon.set_tooltip_text(Some(&battery_text(bat)));
                self.battery_tile.set(false, &icon, &battery_text(bat));
            }
            None => {
                self.battery_icon.set_visible(false);
                self.battery_tile.set(false, "ac-adapter-symbolic", "On mains power");
            }
        }
    }

    fn refresh_dnd(&self) {
        let on = self.dnd_on.get();
        self.quiet.set(on, "weather-clear-night-symbolic", if on { "On" } else { "Off" });
    }

    // ---- lists ---------------------------------------------------------------

    fn open_list(&self, kind: List) {
        self.list_kind.set(Some(kind));
        self.pw_row.set_visible(false);
        self.pw_ssid.replace(None);
        self.list_title.set_label(match kind {
            List::Wifi => "Wi-Fi",
            List::Bluetooth => "Bluetooth",
            List::Outputs => "Sound output",
        });
        if kind == List::Wifi {
            self.send(Command::ScanWifi);
        }
        self.fill_list();
        self.show_named("list", gtk::StackTransitionType::Crossfade);
    }

    fn fill_list(&self) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        let Some(kind) = self.list_kind.get() else { return };
        self.updating.set(true);
        match kind {
            List::Wifi => {
                let n = self.net.borrow();
                self.list_switch.set_visible(true);
                self.list_switch.set_active(n.wifi_enabled);
                if !n.wifi_enabled {
                    self.list.append(&placeholder("Wi-Fi is off"));
                }
                for net in n.networks.iter().take(12) {
                    let lock = net.secure && !net.saved;
                    let note = if net.active { "Connected" } else if net.saved { "Saved" } else { "" };
                    let row = list_row(&wifi_icon(net.strength), &net.ssid, note, lock.then_some("changes-prevent-symbolic"));
                    let (ssid, active, needs_pw) = (net.ssid.clone(), net.active, lock);
                    let weak = self.me.borrow().clone();
                    row.connect_clicked(move |_| {
                        let Some(v) = weak.upgrade() else { return };
                        if active {
                            return;
                        }
                        if needs_pw {
                            v.pw_ssid.replace(Some(ssid.clone()));
                            v.pw_entry.set_text("");
                            v.pw_entry.set_property("placeholder-text", format!("Password for {ssid}"));
                            v.pw_row.set_visible(true);
                            v.pw_entry.grab_focus();
                        } else {
                            v.send(Command::ConnectWifi { ssid: ssid.clone(), password: None });
                        }
                    });
                    self.list.append(&row);
                }
                if n.wifi_enabled && n.networks.is_empty() {
                    self.list.append(&placeholder("Looking for networks…"));
                }
            }
            List::Bluetooth => {
                let b = self.bt_state.borrow();
                self.list_switch.set_visible(b.adapter.is_some());
                self.list_switch.set_active(b.powered);
                if !b.powered {
                    self.list.append(&placeholder("Bluetooth is off"));
                }
                for d in &b.devices {
                    let mut note = if d.connected { "Connected".to_owned() } else { String::new() };
                    if let Some(p) = d.battery {
                        note = if note.is_empty() { format!("{p} %") } else { format!("{note} · {p} %") };
                    }
                    let row = list_row(&format!("{}-symbolic", d.icon), &d.name, &note, None);
                    let (device, on, powered) = (d.path.clone(), !d.connected, b.powered);
                    let cmd = self.cmd.clone();
                    row.connect_clicked(move |r| {
                        if !powered {
                            return;
                        }
                        set_row_note(r, if on { "Connecting…" } else { "Disconnecting…" });
                        let _ = cmd.send(Command::SetDeviceConnected { device: device.clone(), on });
                    });
                    self.list.append(&row);
                }
                if b.powered && b.devices.is_empty() {
                    self.list.append(&placeholder("No paired devices. Pair new ones in COSMIC Settings."));
                }
            }
            List::Outputs => {
                self.list_switch.set_visible(false);
                let s = self.sound.borrow();
                for o in &s.outputs {
                    let is_default = o.name == s.default;
                    let row = list_row("audio-speakers-symbolic", &o.label, "", is_default.then_some("object-select-symbolic"));
                    let (name, cmd) = (o.name.clone(), self.cmd.clone());
                    row.connect_clicked(move |_| {
                        let _ = cmd.send(Command::SetOutput(name.clone()));
                    });
                    self.list.append(&row);
                }
            }
        }
        self.updating.set(false);
    }

    fn connect_with_password(&self) {
        let Some(ssid) = self.pw_ssid.borrow().clone() else { return };
        let pw = self.pw_entry.text().to_string();
        if pw.len() < 8 {
            self.show_status("Wi-Fi passwords have at least 8 characters.");
            return;
        }
        self.send(Command::ConnectWifi { ssid, password: Some(pw) });
        self.pw_entry.set_text("");
        self.pw_row.set_visible(false);
        self.pw_ssid.replace(None);
    }

    // ---- actions ---------------------------------------------------------------

    fn send(&self, c: Command) {
        let _ = self.cmd.send(c);
    }

    fn toggle_bt(&self) {
        let st = self.bt_state.borrow().clone();
        if let Some(adapter) = st.adapter {
            self.send(Command::SetBluetooth { adapter, on: !st.powered });
        }
    }

    /// Airplane mode = every radio off.
    fn airplane_on(&self) -> bool {
        let (n, b) = (self.net.borrow(), self.bt_state.borrow());
        let wifi_off = !n.has_wifi || !n.wifi_enabled;
        let bt_off = b.adapter.is_none() || !b.powered;
        (n.has_wifi || b.adapter.is_some()) && wifi_off && bt_off
    }

    fn toggle_airplane(&self) {
        let adapter = self.bt_state.borrow().adapter.clone();
        if self.airplane_on() {
            self.send(Command::SetWifi(true));
            if let Some(adapter) = adapter
                && self.bt_before_airplane.get()
            {
                self.send(Command::SetBluetooth { adapter, on: true });
            }
        } else {
            self.bt_before_airplane.set(self.bt_state.borrow().powered);
            self.send(Command::SetWifi(false));
            if let Some(adapter) = adapter {
                self.send(Command::SetBluetooth { adapter, on: false });
            }
        }
    }

    fn next_profile(&self) {
        let p = self.power_state.borrow();
        let order = ["power-saver", "balanced", "performance"];
        let avail: Vec<&str> = order.iter().copied().filter(|o| p.profiles.iter().any(|x| x == o)).collect();
        let Some(cur) = p.profile.as_deref() else { return };
        let i = avail.iter().position(|x| *x == cur).unwrap_or(0);
        if let Some(next) = avail.get((i + 1) % avail.len().max(1)) {
            let next = next.to_string();
            drop(p);
            self.send(Command::SetProfile(next));
        }
    }

    /// Runs a program and closes the notch; with `close_first`, the program
    /// starts after the notch is gone (so a screenshot doesn't show it).
    fn launch(&self, argv: &[&str], close_first: bool) {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let run = move || {
            let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
            crate::ui::launch(&argv);
        };
        (self.on_close)();
        if close_first {
            glib::timeout_add_local_once(Duration::from_millis(450), run);
        } else {
            run();
        }
    }

    fn power(&self, action: Action) {
        let needs_confirm = matches!(action, Action::LogOut | Action::Restart | Action::ShutDown);
        let armed = self.armed.get().is_some_and(|(a, t)| a == action && t.elapsed() < CONFIRM);
        if needs_confirm && !armed {
            self.disarm();
            self.armed.set(Some((action, Instant::now())));
            for (a, b, l, _) in &self.power_buttons {
                if *a == action {
                    b.add_css_class("armed");
                    l.set_label("Tap again");
                }
            }
            let weak = self.me.borrow().clone();
            glib::timeout_add_local_once(CONFIRM, move || {
                if let Some(v) = weak.upgrade()
                    && v.armed.get().is_some_and(|(a, t)| a == action && t.elapsed() >= CONFIRM)
                {
                    v.disarm();
                }
            });
            return;
        }
        self.disarm();
        self.send(Command::Power(action));
    }

    fn disarm(&self) {
        self.armed.set(None);
        for (_, b, l, label) in &self.power_buttons {
            b.remove_css_class("armed");
            l.set_label(label);
        }
    }

    fn show_status(&self, msg: &str) {
        self.status.set_label(msg);
        self.status.set_visible(true);
        (self.on_resize)();
        if let Some(id) = self.status_timer.take() {
            id.remove();
        }
        let weak = self.me.borrow().clone();
        let id = glib::timeout_add_local_once(Duration::from_secs(5), move || {
            let Some(v) = weak.upgrade() else { return };
            v.status_timer.replace(None);
            v.status.set_visible(false);
            (v.on_resize)();
        });
        self.status_timer.replace(Some(id));
    }

    // ---- Do Not Disturb (COSMIC config file) ---------------------------------

    fn set_dnd(&self, on: bool) {
        match dnd::write(on) {
            Ok(()) => {
                self.dnd_on.set(on);
                self.refresh_dnd();
            }
            Err(e) => self.show_status(&format!("Do Not Disturb: {e}")),
        }
    }

    /// Do Not Disturb and the keyboard layouts live in COSMIC config files.
    fn watch_files(self: &Rc<Self>) {
        self.dnd_on.set(dnd::read());
        for path in [dnd::path(), keyboard::path()] {
            let file = gio::File::for_path(&path);
            match file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
                Ok(m) => {
                    let weak = Rc::downgrade(self);
                    m.connect_changed(move |_, _, _, _| {
                        if let Some(v) = weak.upgrade() {
                            v.dnd_on.set(dnd::read());
                            v.refresh_dnd();
                            v.refresh_keyboard();
                        }
                    });
                    self.monitors.borrow_mut().push(m);
                }
                Err(e) => eprintln!("[cosmic-notch] can't watch {}: {e}", path.display()),
            }
        }
    }
}

fn held(touched: &Cell<Option<Instant>>) -> bool {
    touched.get().is_some_and(|t| t.elapsed() < SLIDER_HOLD)
}

fn grid() -> gtk::Grid {
    let g = gtk::Grid::new();
    g.set_column_homogeneous(true);
    g.set_row_homogeneous(true);
    g.set_column_spacing(10);
    g.set_row_spacing(10);
    g
}

fn square_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("cc-square");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b
}

fn back_button() -> gtk::Button {
    let b = gtk::Button::from_icon_name("go-previous-symbolic");
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some("Back"));
    b.set_focus_on_click(false);
    b
}

fn arrow_button(icon: &str, side: gtk::Align) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("cc-arrow");
    b.set_halign(side);
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b
}

/// Hides an arrow without giving up its gutter, so the layout doesn't shift.
fn show_arrow(b: &gtk::Button, on: bool) {
    b.set_opacity(if on { 1.0 } else { 0.0 });
    b.set_can_target(on);
}

fn placeholder(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("notch-placeholder");
    l.set_margin_top(6);
    l.set_margin_bottom(6);
    l.set_wrap(true);
    l
}

/// A clickable list row: icon, name, a note on the right, an optional end icon.
fn list_row(icon: &str, name: &str, note: &str, end_icon: Option<&str>) -> gtk::Button {
    let i = gtk::Image::from_icon_name(icon);
    i.set_pixel_size(16);
    let n = gtk::Label::new(Some(name));
    n.set_xalign(0.0);
    n.set_hexpand(true);
    n.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let note_l = gtk::Label::new(Some(note));
    note_l.add_css_class("notch-row-note");
    note_l.set_widget_name("note");
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    b.append(&i);
    b.append(&n);
    b.append(&note_l);
    if let Some(e) = end_icon {
        let ei = gtk::Image::from_icon_name(e);
        ei.set_pixel_size(14);
        b.append(&ei);
    }
    let row = gtk::Button::new();
    row.set_child(Some(&b));
    row.add_css_class("notch-row");
    row.set_focus_on_click(false);
    row
}

fn set_row_note(row: &gtk::Button, text: &str) {
    let Some(b) = row.child() else { return };
    let mut c = b.first_child();
    while let Some(w) = c {
        if w.widget_name() == "note"
            && let Ok(l) = w.clone().downcast::<gtk::Label>()
        {
            l.set_label(text);
        }
        c = w.next_sibling();
    }
}
