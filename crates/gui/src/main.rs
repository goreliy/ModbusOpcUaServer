//! `opc-modbus-config` — десктопный конфигуратор OPC Modbus Server (egui).
//!
//! Редактирует `ConfigV1` напрямую (все поля схемы), живая валидация тем же
//! кодом, что и сервер, хэширование паролей и пробное чтение устройства по
//! Modbus прямо из окна (наладка без запуска сервера).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod assistant;
mod history;
mod remote;
mod server;
mod testpoll;

use eframe::egui;

fn main() -> eframe::Result {
    let args: Vec<_> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--tray") {
        let path = args
            .windows(2)
            .find(|pair| pair[0] == "--config")
            .map(|pair| std::path::PathBuf::from(&pair[1]))
            .unwrap_or_else(svc_host::mcp::default_config_path);
        svc_host::tray::monitor(path);
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--build-info") {
        println!("{}", svc_host::build_info());
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 600.0])
            .with_title("Конфигуратор OPC Modbus Server"),
        ..Default::default()
    };
    eframe::run_native(
        "opc-modbus-config",
        options,
        Box::new(|cc| {
            app::install_fonts(&cc.egui_ctx);
            let logs = server::install_log_capture();
            Ok(Box::new(app::ConfigApp::new(logs)))
        }),
    )
}
