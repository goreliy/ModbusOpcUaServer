//! Chat layout: conversation and composer stay separate from tool diagnostics.
use super::*;
use egui::scroll_area::ScrollBarVisibility;

impl Assistant {
    pub(super) fn chat_ui(&mut self, ui: &mut egui::Ui, path: Option<PathBuf>, dirty: bool) {
        let busy = self.rx.is_some();
        ui.heading("Локальный помощник");
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&self.model).strong());
            if ui.button("Модели и подключение…").clicked() {
                self.settings_open = true;
            }
            if ui.button("К последнему сообщению ↓").clicked() {
                self.scroll_to_latest = true;
            }
            if ui.small_button("Журнал действий").clicked() {
                self.diagnostics_open = true;
            }
        });
        // Reserve input first. Even a huge reply cannot move it below the window.
        let composer = egui::TopBottomPanel::bottom("ai-composer")
            .exact_height(if dirty { 150.0 } else { 126.0 })
            .show_inside(ui, |ui| self.composer(ui, path, dirty));
        ui.label(&self.status);
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!(
                    "Ожидание: {:.0} с",
                    self.request_started
                        .map(|t| t.elapsed().as_secs_f64())
                        .unwrap_or(0.0)
                ));
                if ui.button("Отменить").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                    if let Some((_, _, answer)) = self.approval.take() {
                        answer.send(false).ok();
                    }
                    self.status = "Отмена запрошена".into();
                }
            });
        }
        if let Some((name, args, answer)) = self.approval.clone() {
            ui.group(|ui| {
                ui.label(RichText::new(format!("Подтвердите операцию: {name}")).strong());
                egui::ScrollArea::both()
                    .id_salt("ai-approval")
                    .max_height(120.0)
                    .scroll_bar_visibility(ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        ui.monospace(serde_json::to_string_pretty(&args).unwrap_or_default());
                    });
                ui.horizontal(|ui| {
                    for (label, allow) in [("Выполнить", true), ("Отклонить", false)]
                    {
                        if ui.button(label).clicked() {
                            answer.send(allow).ok();
                            self.approval = None;
                        }
                    }
                });
            });
        }
        ui.separator();
        ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
        let chat = egui::ScrollArea::vertical()
            .id_salt("ai-chat-v2")
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysVisible)
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_height(ui.available_height().max(0.0))
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                let mut visible = 0;
                for (role, text) in &self.transcript {
                    // Technical payloads belong only in the separate diagnostics window.
                    if text.starts_with("MCP · ") {
                        continue;
                    }
                    visible += 1;
                    egui::Frame::group(ui.style())
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(RichText::new(role).strong());
                            ui.add(egui::Label::new(text).wrap().selectable(true));
                        });
                    ui.add_space(8.0);
                }
                if visible == 0 {
                    ui.add_space(12.0);
                    ui.label("Напишите задачу в поле снизу. Например: «Покажи каналы и ошибки».");
                }
                if self.scroll_to_latest {
                    ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                }
            });
        self.scroll_to_latest = false;
        #[cfg(test)]
        {
            self.last_layout = Some((composer.response.rect, chat.inner_rect, chat.content_size));
            self.last_scroll_offset = chat.state.offset.y;
        }
        #[cfg(not(test))]
        let _ = (composer, chat);

        if self.settings_open {
            let mut open = self.settings_open;
            egui::Window::new("Модели и подключение")
                .open(&mut open)
                .default_width(720.0)
                .default_height(480.0)
                .vscroll(true)
                .show(ui.ctx(), |ui| self.model_settings(ui));
            self.settings_open = open;
        }
        if self.diagnostics_open {
            let mut open = self.diagnostics_open;
            egui::Window::new("Журнал действий помощника")
                .open(&mut open)
                .default_width(720.0)
                .default_height(440.0)
                .show(ui.ctx(), |ui| {
                    ui.label("Технические результаты вызовов. Ответы помощника находятся в чате.");
                    ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .id_salt("ai-tool-journal")
                        .scroll_bar_visibility(ScrollBarVisibility::AlwaysVisible)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (index, (_, text)) in self.transcript.iter().enumerate() {
                                let Some((name, raw)) =
                                    text.strip_prefix("MCP · ").and_then(|s| s.split_once('\n'))
                                else {
                                    continue;
                                };
                                egui::CollapsingHeader::new(format!("{name} · раскрыть данные"))
                                    .id_salt(("ai-tool", index))
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        if ui.button("Копировать данные").clicked()
                                        {
                                            ui.output_mut(|o| o.copied_text = raw.into());
                                        }
                                        egui::ScrollArea::both()
                                            .id_salt(("ai-tool-data", index))
                                            .max_height(220.0)
                                            .auto_shrink([false, false])
                                            .scroll_bar_visibility(
                                                ScrollBarVisibility::AlwaysVisible,
                                            )
                                            .show(ui, |ui| {
                                                ui.monospace(raw);
                                            });
                                    });
                            }
                        });
                });
            self.diagnostics_open = open;
        }
    }
}
