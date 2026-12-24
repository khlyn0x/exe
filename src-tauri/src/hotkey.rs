use crate::engine::MacroEngine;
use crate::input::{key_name_to_vk, send_key_down, send_key_tap, send_key_up, send_mouse_click};
use crate::settings::{ActionType, ActivationMode, Binding, MacroButton, MacroSettings, TriggerType};
use crate::discord::DiscordClient;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use tauri::AppHandle;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_F6, VK_F7, VK_F8, VK_F9, VK_SPACE, VK_XBUTTON1, VK_XBUTTON2,
};

#[derive(Clone)]
pub struct HotkeyController {
    listener: Arc<Mutex<Option<JoinHandle<()>>>>,
    running: Arc<AtomicBool>,
    discord: Option<Arc<DiscordClient>>,
}

#[derive(Clone)]
struct BindingRuntime {
    binding: Binding,
    trigger_vk: u32,
    was_down: bool,
    active: bool,
}

impl HotkeyController {
    pub fn new() -> Self {
        Self {
            listener: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            discord: None,
        }
    }

    pub fn set_discord(&mut self, discord: Arc<DiscordClient>) {
        self.discord = Some(discord);
    }

    pub fn register(
        &self,
        app: AppHandle,
        engine: Arc<MacroEngine>,
        settings: Arc<Mutex<MacroSettings>>,
        key: Option<String>,
    ) -> Result<(), String> {
        let mut listener = self.listener.lock();

        // Stop previous thread
        self.running.store(false, Ordering::SeqCst);
        if let Some(prev) = listener.take() {
            let _ = prev.join();
        }

        let key_string = key.unwrap_or_else(|| "F6".into());
        let activation_vk = parse_key(&key_string).unwrap_or(VK_F6.0 as u32);

        let running = self.running.clone();
        running.store(true, Ordering::SeqCst);

        let discord_clone = self.discord.clone();

        let handle = thread::Builder::new()
            .name("hotkey-listener".into())
            .spawn(move || {
                let mut was_down = false;
                let mut binding_states: Vec<BindingRuntime> = Vec::new();
                let mut last_bindings_sig = String::new();

                while running.load(Ordering::SeqCst) {
                    let state_snapshot = settings.lock().clone();

                    // Refresh binding runtimes when bindings change
                    let sig = bindings_signature(&state_snapshot.bindings);
                    if sig != last_bindings_sig {
                        binding_states = state_snapshot
                            .bindings
                            .iter()
                            .filter(|b| b.enabled)
                            .filter_map(|b| {
                                parse_key(&b.trigger).map(|vk| BindingRuntime {
                                    binding: b.clone(),
                                    trigger_vk: vk,
                                    was_down: false,
                                    active: false,
                                })
                            })
                            .collect();
                        last_bindings_sig = sig;
                    }

                    // --- Main macro activation key handling (existing behavior) ---
                    if engine.is_armed() {
                        let is_down = is_key_down(activation_vk);
                        if is_down && !was_down {
                            match state_snapshot.activation_mode {
                                ActivationMode::Toggle => {
                                    let _ = engine.toggle_with_settings(app.clone(), state_snapshot.clone());
                                    if let Some(ref discord) = discord_clone {
                                        if engine.status().running {
                                            discord.set_active(state_snapshot.max_cps);
                                        } else {
                                            discord.set_idle();
                                        }
                                    }
                                }
                                ActivationMode::Hold => {
                                    let _ = engine.start(app.clone(), state_snapshot.clone());
                                    if let Some(ref discord) = discord_clone {
                                        discord.set_active(state_snapshot.max_cps);
                                    }
                                }
                            }
                        } else if !is_down && was_down {
                            if let ActivationMode::Hold = state_snapshot.activation_mode {
                                let _ = engine.stop(app.clone());
                                if let Some(ref discord) = discord_clone {
                                    discord.set_idle();
                                }
                            }
                        }
                        was_down = is_down;
                    } else {
                        was_down = false;
                    }

                    // --- Custom bindings (X-Mouse style) ---
                    for br in binding_states.iter_mut() {
                        let is_down = is_key_down(br.trigger_vk);
                        match br.binding.mode {
                            ActivationMode::Hold => {
                                if is_down && !br.was_down {
                                    // press
                                    br.active = true;
                                    let _ = perform_action_start(&app, &engine, &settings, &br.binding);
                                } else if !is_down && br.was_down {
                                    // release
                                    br.active = false;
                                    let _ = perform_action_end(&app, &engine, &settings, &br.binding);
                                }
                            }
                            ActivationMode::Toggle => {
                                if is_down && !br.was_down {
                                    if br.active {
                                        br.active = false;
                                        let _ = perform_action_end(&app, &engine, &settings, &br.binding);
                                    } else {
                                        br.active = true;
                                        let _ = perform_action_start(&app, &engine, &settings, &br.binding);
                                    }
                                }
                            }
                        }
                        br.was_down = is_down;
                    }

                    thread::sleep(std::time::Duration::from_millis(15));
                }

                // Best-effort release any held key actions
                for br in binding_states.iter_mut() {
                    if br.active {
                        let _ = perform_action_end(&app, &engine, &settings, &br.binding);
                        br.active = false;
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        *listener = Some(handle);
        Ok(())
    }
}

fn bindings_signature(bindings: &[Binding]) -> String {
    // Simple signature to detect changes
    let mut s = String::new();
    for b in bindings {
        s.push_str(&b.id);
        s.push('|');
        s.push_str(if b.enabled { "1" } else { "0" });
        s.push('|');
        s.push_str(&b.trigger);
        s.push('|');
        s.push_str(match b.trigger_type {
            TriggerType::Mouse => "m",
            TriggerType::Keyboard => "k",
        });
        s.push('|');
        s.push_str(match b.action {
            ActionType::MouseClick => "mc",
            ActionType::KeyPress => "kp",
            ActionType::ToggleMacro => "tm",
        });
        s.push('|');
        s.push_str(&b.action_value);
        s.push('|');
        s.push_str(match b.mode {
            ActivationMode::Hold => "h",
            ActivationMode::Toggle => "t",
        });
        s.push(';');
    }
    s
}

fn perform_action_start(
    app: &AppHandle,
    engine: &Arc<MacroEngine>,
    settings: &Arc<Mutex<MacroSettings>>,
    binding: &Binding,
) -> Result<(), String> {
    match binding.action {
        ActionType::MouseClick => {
            let button = parse_mouse_button(&binding.action_value).unwrap_or(MacroButton::Left);
            // For hold mode this sends one click; for toggle mode also one click (acts as trigger).
            // Users can combine with macro toggle for repeated clicking.
            send_mouse_click(&button)
        }
        ActionType::KeyPress => {
            let vk = key_name_to_vk(&binding.action_value)
                .ok_or_else(|| format!("Unknown key: {}", binding.action_value))?;
            match binding.mode {
                ActivationMode::Hold => send_key_down(vk),
                ActivationMode::Toggle => send_key_tap(vk),
            }
        }
        ActionType::ToggleMacro => {
            // Ensure macro is armed so toggle has effect; arming is harmless if already armed.
            let _ = engine.arm();
            let snapshot = settings.lock().clone();
            let _ = engine.toggle_with_settings(app.clone(), snapshot);
            Ok(())
        }
    }
}

fn perform_action_end(
    app: &AppHandle,
    engine: &Arc<MacroEngine>,
    _settings: &Arc<Mutex<MacroSettings>>,
    binding: &Binding,
) -> Result<(), String> {
    match binding.action {
        ActionType::KeyPress => {
            if binding.mode == ActivationMode::Hold {
                let vk = key_name_to_vk(&binding.action_value)
                    .ok_or_else(|| format!("Unknown key: {}", binding.action_value))?;
                send_key_up(vk)?;
            }
            Ok(())
        }
        ActionType::MouseClick => {
            // no-op (we only send a click on start)
            Ok(())
        }
        ActionType::ToggleMacro => {
            // For hold mode on toggle-macro, stop on release (acts like hold-to-run)
            if binding.mode == ActivationMode::Hold {
                let _ = engine.stop(app.clone());
            }
            Ok(())
        }
    }
}

fn parse_mouse_button(v: &str) -> Option<MacroButton> {
    match v.to_lowercase().as_str() {
        "left" | "lbutton" | "mouse1" => Some(MacroButton::Left),
        "right" | "rbutton" | "mouse2" => Some(MacroButton::Right),
        "middle" | "mbutton" | "mouse3" => Some(MacroButton::Middle),
        _ => None,
    }
}

fn is_key_down(vk: u32) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

pub fn parse_key(key: &str) -> Option<u32> {
    match key.to_uppercase().as_str() {
        // Function keys
        "F1" => Some(0x70),
        "F2" => Some(0x71),
        "F3" => Some(0x72),
        "F4" => Some(0x73),
        "F5" => Some(0x74),
        "F6" => Some(VK_F6.0 as u32),
        "F7" => Some(VK_F7.0 as u32),
        "F8" => Some(VK_F8.0 as u32),
        "F9" => Some(VK_F9.0 as u32),
        "F10" => Some(0x79),
        "F11" => Some(0x7A),
        "F12" => Some(0x7B),
        // Special keys
        "SPACE" | " " => Some(VK_SPACE.0 as u32),
        "ENTER" | "RETURN" => Some(0x0D),
        "TAB" => Some(0x09),
        "ESC" | "ESCAPE" => Some(0x1B),
        "SHIFT" => Some(0x10),
        "CTRL" | "CONTROL" => Some(0x11),
        "ALT" => Some(0x12),
        "BACKSPACE" => Some(0x08),
        "DELETE" | "DEL" => Some(0x2E),
        "INSERT" | "INS" => Some(0x2D),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "PAGEUP" => Some(0x21),
        "PAGEDOWN" => Some(0x22),
        "UP" | "ARROWUP" => Some(0x26),
        "DOWN" | "ARROWDOWN" => Some(0x28),
        "LEFT" | "ARROWLEFT" => Some(0x25),
        "RIGHT" | "ARROWRIGHT" => Some(0x27),
        "XBUTTON1" | "MOUSE4" => Some(VK_XBUTTON1.0 as u32),
        "XBUTTON2" | "MOUSE5" => Some(VK_XBUTTON2.0 as u32),
        "MBUTTON" | "MOUSE3" | "MIDDLEMOUSE" => Some(0x04), // VK_MBUTTON
        "LBUTTON" | "MOUSE1" => Some(0x01),
        "RBUTTON" | "MOUSE2" => Some(0x02),
        // Letter keys (A-Z)
        "A" => Some(0x41),
        "B" => Some(0x42),
        "C" => Some(0x43),
        "D" => Some(0x44),
        "E" => Some(0x45),
        "F" => Some(0x46),
        "G" => Some(0x47),
        "H" => Some(0x48),
        "I" => Some(0x49),
        "J" => Some(0x4A),
        "K" => Some(0x4B),
        "L" => Some(0x4C),
        "M" => Some(0x4D),
        "N" => Some(0x4E),
        "O" => Some(0x4F),
        "P" => Some(0x50),
        "Q" => Some(0x51),
        "R" => Some(0x52),
        "S" => Some(0x53),
        "T" => Some(0x54),
        "U" => Some(0x55),
        "V" => Some(0x56),
        "W" => Some(0x57),
        "X" => Some(0x58),
        "Y" => Some(0x59),
        "Z" => Some(0x5A),
        // Number keys
        "0" => Some(0x30),
        "1" => Some(0x31),
        "2" => Some(0x32),
        "3" => Some(0x33),
        "4" => Some(0x34),
        "5" => Some(0x35),
        "6" => Some(0x36),
        "7" => Some(0x37),
        "8" => Some(0x38),
        "9" => Some(0x39),
        ";" => Some(0xBA),
        "=" => Some(0xBB),
        "," => Some(0xBC),
        "-" => Some(0xBD),
        "." => Some(0xBE),
        "/" => Some(0xBF),
        "`" => Some(0xC0),
        "[" => Some(0xDB),
        "\\" => Some(0xDC),
        "]" => Some(0xDD),
        "'" => Some(0xDE),
        _ => None,
    }
}
