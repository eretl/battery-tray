//! UI strings, chosen from the Windows display language.

use std::sync::OnceLock;

pub struct Strings {
    pub battery: &'static str,
    pub reading: &'static str,
    pub charging: &'static str,
    pub low: &'static str,
    pub on_battery: &'static str,
    pub not_connected: &'static str,
    pub refreshing: &'static str,
    /// `{}` is replaced with the time.
    pub updated: &'static str,
    pub pin_hint: &'static str,
    pub tip_reading: &'static str,
    pub no_devices: &'static str,
    pub refresh: &'static str,
    pub quit: &'static str,
    pub settings: &'static str,
    pub start_with_windows: &'static str,
    pub devices: &'static str,
    pub alerts: &'static str,
    pub show: &'static str,
    pub alert_low: &'static str,
    pub alert_critical: &'static str,
    pub off: &'static str,
}

const EN: Strings = Strings {
    battery: "Battery",
    reading: "Reading devices…",
    charging: "Charging",
    low: "Low battery",
    on_battery: "On battery",
    not_connected: "Not connected",
    refreshing: "Refreshing…",
    updated: "Updated {}",
    pin_hint: "Click a device to pin it to the taskbar",
    tip_reading: "Battery: reading…",
    no_devices: "No devices connected",
    refresh: "Refresh",
    quit: "Quit",
    settings: "Settings",
    start_with_windows: "Start with Windows",
    devices: "Devices",
    alerts: "Alerts",
    show: "Show",
    alert_low: "Battery is low.",
    alert_critical: "Battery is almost empty. Charge it soon.",
    off: "Off",
};

const CS: Strings = Strings {
    battery: "Baterie",
    reading: "Načítání zařízení…",
    charging: "Nabíjí se",
    low: "Slabá baterie",
    on_battery: "Na baterii",
    not_connected: "Nepřipojeno",
    refreshing: "Obnovování…",
    updated: "Aktualizováno {}",
    pin_hint: "Kliknutím připnete zařízení na hlavní panel",
    tip_reading: "Baterie: načítání…",
    no_devices: "Žádná připojená zařízení",
    refresh: "Obnovit",
    quit: "Ukončit",
    settings: "Nastavení",
    start_with_windows: "Spouštět se systémem Windows",
    devices: "Zařízení",
    alerts: "Upozornění",
    show: "Zobrazit",
    alert_low: "Baterie je slabá.",
    alert_critical: "Baterie je téměř vybitá. Brzy ji nabijte.",
    off: "Vypnuto",
};

const ZH: Strings = Strings {
    battery: "电池",
    reading: "正在读取设备…",
    charging: "正在充电",
    low: "电量低",
    on_battery: "使用电池",
    not_connected: "未连接",
    refreshing: "正在刷新…",
    updated: "更新于 {}",
    pin_hint: "单击设备可将其固定到任务栏",
    tip_reading: "电池：正在读取…",
    no_devices: "未连接任何设备",
    refresh: "刷新",
    quit: "退出",
    settings: "设置",
    start_with_windows: "开机时启动",
    devices: "设备",
    alerts: "低电量提醒",
    show: "显示",
    alert_low: "电量低。",
    alert_critical: "电量即将耗尽，请尽快充电。",
    off: "关",
};

const ES: Strings = Strings {
    battery: "Batería",
    reading: "Leyendo dispositivos…",
    charging: "Cargando",
    low: "Batería baja",
    on_battery: "Con batería",
    not_connected: "No conectado",
    refreshing: "Actualizando…",
    updated: "Actualizado a las {}",
    pin_hint: "Haz clic en un dispositivo para anclarlo",
    tip_reading: "Batería: leyendo…",
    no_devices: "No hay dispositivos conectados",
    refresh: "Actualizar",
    quit: "Salir",
    settings: "Configuración",
    start_with_windows: "Iniciar con Windows",
    devices: "Dispositivos",
    alerts: "Avisos",
    show: "Mostrar",
    alert_low: "Batería baja.",
    alert_critical: "La batería está casi agotada. Cárgala pronto.",
    off: "Desactivado",
};

const FR: Strings = Strings {
    battery: "Batterie",
    reading: "Lecture des appareils…",
    charging: "En charge",
    low: "Batterie faible",
    on_battery: "Sur batterie",
    not_connected: "Non connecté",
    refreshing: "Actualisation…",
    updated: "Mis à jour à {}",
    pin_hint: "Cliquez sur un appareil pour l’épingler",
    tip_reading: "Batterie : lecture…",
    no_devices: "Aucun appareil connecté",
    refresh: "Actualiser",
    quit: "Quitter",
    settings: "Paramètres",
    start_with_windows: "Lancer au démarrage de Windows",
    devices: "Appareils",
    alerts: "Alertes",
    show: "Afficher",
    alert_low: "Batterie faible.",
    alert_critical: "La batterie est presque vide. Rechargez-la bientôt.",
    off: "Désactivé",
};

const DE: Strings = Strings {
    battery: "Akku",
    reading: "Geräte werden gelesen…",
    charging: "Wird geladen",
    low: "Akku schwach",
    on_battery: "Akkubetrieb",
    not_connected: "Nicht verbunden",
    refreshing: "Wird aktualisiert…",
    updated: "Aktualisiert um {}",
    pin_hint: "Gerät anklicken, um es an die Taskleiste anzuheften",
    tip_reading: "Akku: wird gelesen…",
    no_devices: "Keine Geräte verbunden",
    refresh: "Aktualisieren",
    quit: "Beenden",
    settings: "Einstellungen",
    start_with_windows: "Mit Windows starten",
    devices: "Geräte",
    alerts: "Warnungen",
    show: "Anzeigen",
    alert_low: "Akku schwach.",
    alert_critical: "Der Akku ist fast leer. Bitte bald aufladen.",
    off: "Aus",
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

/// Strings for the Windows display language (English if it isn't translated).
/// `BATTERY_TRAY_LANG` (en, cs, zh, es, fr, de) overrides it for testing.
pub fn tr() -> &'static Strings {
    static S: OnceLock<&'static Strings> = OnceLock::new();
    S.get_or_init(|| {
        let code = std::env::var("BATTERY_TRAY_LANG").ok().unwrap_or_else(|| {
            // Primary language id = low 10 bits of the LANGID.
            match unsafe { GetUserDefaultUILanguage() } & 0x3FF {
                0x05 => "cs",
                0x04 => "zh",
                0x0A => "es",
                0x0C => "fr",
                0x07 => "de",
                _ => "en",
            }
            .into()
        });
        match code.as_str() {
            "cs" => &CS,
            "zh" => &ZH,
            "es" => &ES,
            "fr" => &FR,
            "de" => &DE,
            _ => &EN,
        }
    })
}
