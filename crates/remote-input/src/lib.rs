#![forbid(unsafe_code)]

//! Focused desktop input over the shared session command channel.

use std::collections::HashMap;

use remote_core::{
    driver::TrySendFailed,
    keys::{char_to_keysym, NamedKey},
    ClientCommand, ProtocolKind, SessionHandle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    fn mask(self) -> u16 {
        1 << match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub super_key: bool,
}

/// How a remote frame is placed inside a viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameFit {
    #[default]
    AspectFit,
    Fill,
    ActualSize,
}

/// The rectangle shared by video presentation and pointer projection.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    origin: (f32, f32),
    size: (f32, f32),
    desktop: (u16, u16),
    region_origin: (u16, u16),
    region_size: (u16, u16),
}

impl Viewport {
    pub fn contain(origin: (f32, f32), size: (f32, f32), desktop: (u16, u16)) -> Option<Self> {
        Self::place(origin, size, desktop, FrameFit::AspectFit, 1.)
    }

    pub fn place(
        origin: (f32, f32),
        size: (f32, f32),
        desktop: (u16, u16),
        fit: FrameFit,
        display_scale: f32,
    ) -> Option<Self> {
        Self::place_region(origin, size, desktop, None, fit, display_scale)
    }

    /// Scale a selected desktop region while keeping input in desktop coordinates.
    pub fn place_region(
        origin: (f32, f32),
        size: (f32, f32),
        desktop: (u16, u16),
        region: Option<remote_core::events::ScreenInfo>,
        fit: FrameFit,
        display_scale: f32,
    ) -> Option<Self> {
        if desktop.0 == 0
            || desktop.1 == 0
            || !origin.0.is_finite()
            || !origin.1.is_finite()
            || !size.0.is_finite()
            || !size.1.is_finite()
            || size.0 <= 0.
            || size.1 <= 0.
            || !display_scale.is_finite()
            || display_scale <= 0.
        {
            return None;
        }
        let (region_origin, region_size) = region
            .map(|screen| ((screen.x, screen.y), (screen.width, screen.height)))
            .unwrap_or(((0, 0), desktop));
        if region_size.0 == 0
            || region_size.1 == 0
            || u32::from(region_origin.0) + u32::from(region_size.0) > u32::from(desktop.0)
            || u32::from(region_origin.1) + u32::from(region_size.1) > u32::from(desktop.1)
        {
            return None;
        }
        let frame = (f32::from(region_size.0), f32::from(region_size.1));
        let placed = match fit {
            FrameFit::Fill => size,
            FrameFit::AspectFit => {
                let scale = (size.0 / frame.0).min(size.1 / frame.1);
                (frame.0 * scale, frame.1 * scale)
            }
            FrameFit::ActualSize => (frame.0 / display_scale, frame.1 / display_scale),
        };
        if !placed.0.is_finite() || !placed.1.is_finite() || placed.0 <= 0. || placed.1 <= 0. {
            return None;
        }
        Some(Self {
            origin: (
                origin.0 + (size.0 - placed.0) / 2.,
                origin.1 + (size.1 - placed.1) / 2.,
            ),
            size: placed,
            desktop,
            region_origin,
            region_size,
        })
    }

    pub fn bounds(self) -> ((f32, f32), (f32, f32)) {
        (self.origin, self.size)
    }

    pub fn project(self, point: (f32, f32)) -> Option<(u16, u16)> {
        let x = (point.0 - self.origin.0) * f32::from(self.region_size.0) / self.size.0;
        let y = (point.1 - self.origin.1) * f32::from(self.region_size.1) / self.size.1;
        if x >= 0.
            && y >= 0.
            && x < f32::from(self.region_size.0)
            && y < f32::from(self.region_size.1)
        {
            Some((
                self.region_origin.0 + x as u16,
                self.region_origin.1 + y as u16,
            ))
        } else {
            None
        }
    }

    pub fn contains_remote(self, (x, y): (u16, u16)) -> bool {
        x >= self.region_origin.0
            && y >= self.region_origin.1
            && x - self.region_origin.0 < self.region_size.0
            && y - self.region_origin.1 < self.region_size.1
    }

    pub fn frame_bounds(self) -> ((f32, f32), (f32, f32)) {
        self.remote_rect((0., 0.), self.desktop)
    }

    /// Scale around the view's center while retaining the same source region.
    pub fn zoom(mut self, factor: f32) -> Self {
        if factor.is_finite() && (0.25..=8.).contains(&factor) {
            self.origin.0 += self.size.0 * (1. - factor) / 2.;
            self.origin.1 += self.size.1 * (1. - factor) / 2.;
            self.size.0 *= factor;
            self.size.1 *= factor;
        }
        self
    }

    pub fn remote_rect(self, origin: (f32, f32), size: (u16, u16)) -> ((f32, f32), (f32, f32)) {
        let x = self.size.0 / f32::from(self.region_size.0);
        let y = self.size.1 / f32::from(self.region_size.1);
        (
            (
                self.origin.0 + (origin.0 - f32::from(self.region_origin.0)) * x,
                self.origin.1 + (origin.1 - f32::from(self.region_origin.1)) * y,
            ),
            (f32::from(size.0) * x, f32::from(size.1) * y),
        )
    }

    /// Pan oversized axes based on the pointer's position in the viewport.
    pub fn pan_to(mut self, origin: (f32, f32), size: (f32, f32), pointer: (f32, f32)) -> Self {
        let axis = |start: f32, avail: f32, drawn: f32, point: f32, centered: f32| {
            if drawn <= avail || !point.is_finite() || avail <= 0. {
                return centered;
            }
            let fraction = ((point - start) / avail).clamp(0., 1.);
            start - (drawn - avail) * fraction
        };
        self.origin.0 = axis(origin.0, size.0, self.size.0, pointer.0, self.origin.0);
        self.origin.1 = axis(origin.1, size.1, self.size.1, pointer.1, self.origin.1);
        self
    }

    /// Place a framebuffer region in a pane whose geometry was already resolved.
    pub fn place_display(
        origin: (f32, f32),
        size: (f32, f32),
        desktop: (u16, u16),
        display: remote_core::AppleDisplayInfo,
        fit: FrameFit,
        display_scale: f32,
    ) -> Option<Self> {
        let r = display.backing;
        Self::place_region(
            origin,
            size,
            desktop,
            Some(remote_core::ScreenInfo {
                id: display.id,
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                flags: 0,
                primary: display.primary,
            }),
            fit,
            display_scale,
        )
    }

    /// Compose different-density displays in their logical desktop layout.
    /// Each resulting viewport projects back into its own backing region.
    pub fn mixed_density(
        origin: (f32, f32),
        size: (f32, f32),
        desktop: (u16, u16),
        displays: &[remote_core::AppleDisplayInfo],
        fit: FrameFit,
        zoom: f32,
        pan: Option<(f32, f32)>,
    ) -> Option<Vec<Self>> {
        if !displays.iter().any(|d| d.density == 1.) || !displays.iter().any(|d| d.density > 1.) {
            return None;
        }
        let points = displays
            .iter()
            .fold(remote_core::Rect::new(0, 0, 0, 0), |bounds, display| {
                bounds.union(&display.points)
            });
        let overall = Self::place(origin, size, (points.width, points.height), fit, 1.)?.zoom(zoom);
        let overall = pan.map_or(overall, |point| overall.pan_to(origin, size, point));
        displays
            .iter()
            .map(|display| {
                let d = display.points;
                let (origin, size) = overall.remote_rect(
                    (f32::from(d.x - points.x), f32::from(d.y - points.y)),
                    (d.width, d.height),
                );
                Self::place_display(origin, size, desktop, *display, FrameFit::Fill, 1.)
            })
            .collect()
    }
}

#[derive(Default)]
struct HeldInput {
    keys: HashMap<String, (u32, Option<u32>)>,
    modifiers: Modifiers,
    buttons: u16,
    pointer: Option<(u16, u16)>,
    wheel_remainder: (f32, f32),
}

/// The UI owns one controller per session and releases it on focus loss.
/// Pointer motion can be dropped under backpressure. Dropping a transition
/// could leave a remote button held, so a failed transition cancels the session.
pub struct Input {
    session: SessionHandle,
    held: Option<HeldInput>,
    physical_keys: bool,
}

impl Input {
    pub fn new(session: SessionHandle) -> Self {
        Self {
            session,
            held: None,
            physical_keys: false,
        }
    }

    /// Create an input controller for another view of this session.
    pub fn new_view(&self) -> Self {
        let mut input = Self::new(self.session.clone());
        input.set_physical_keys(self.physical_keys);
        input
    }

    pub fn active(&self) -> bool {
        self.held.is_some()
    }

    pub fn enable(&mut self) -> Result<(), TrySendFailed> {
        if !self.active() {
            self.session.try_send(ClientCommand::SetViewOnly(false))?;
            self.held = Some(HeldInput::default());
        }
        Ok(())
    }

    pub fn release(&mut self) -> Result<(), TrySendFailed> {
        if self.held.take().is_some() {
            self.send(ClientCommand::ReleaseAllKeys)?;
            self.send(ClientCommand::SetViewOnly(true))?;
        }
        Ok(())
    }

    pub fn set_physical_keys(&mut self, enabled: bool) {
        self.physical_keys = enabled;
    }

    /// Send a deliberate shortcut as paired presses and releases. Keep any
    /// physical keys already held by the user in their existing state.
    pub fn shortcut(&self, shortcut: Shortcut) -> Result<(), TrySendFailed> {
        let Some(held) = &self.held else {
            return Ok(());
        };
        let keys = shortcut.keys();
        let mut commands = Vec::with_capacity(keys.len() * 2);
        let key_command = |name| {
            let key = NamedKey::lookup(name).expect("known shortcut key");
            let modifier = match name {
                "ControlLeft" => held.modifiers.control,
                "AltLeft" => held.modifiers.alt,
                "MetaLeft" => held.modifiers.super_key,
                _ => false,
            };
            if modifier || held.keys.values().any(|&(keysym, _)| keysym == key.keysym) {
                return None;
            }
            Some(key)
        };
        let scan = self.physical_keys || self.session.kind == ProtocolKind::Rdp;
        commands.extend(keys.iter().copied().filter_map(key_command).map(|key| {
            ClientCommand::Key {
                keysym: key.keysym,
                keycode: scan.then_some(key.scancode),
                down: true,
            }
        }));
        commands.extend(
            keys.iter()
                .rev()
                .copied()
                .filter_map(key_command)
                .map(|key| ClientCommand::Key {
                    keysym: key.keysym,
                    keycode: scan.then_some(key.scancode),
                    down: false,
                }),
        );
        if commands.is_empty() {
            return Ok(());
        }
        self.session.try_send_ordered(commands)
    }

    pub fn key(
        &mut self,
        identity: &str,
        character: Option<char>,
        down: bool,
    ) -> Result<(), TrySendFailed> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        if !down {
            return match held.keys.remove(identity) {
                Some((keysym, scancode)) => self.send_key(keysym, scancode, false),
                None => Ok(()),
            };
        }
        let named = NamedKey::lookup(identity);
        let character = character.filter(|character| !character.is_control());
        let keys = held.keys.get(identity).copied().or_else(|| {
            let keysym = character
                .map(char_to_keysym)
                .or_else(|| named.map(|key| key.keysym))?;
            let chord = held.modifiers.control || held.modifiers.alt || held.modifiers.super_key;
            let scancode = if self.physical_keys
                || (self.session.kind == ProtocolKind::Rdp && (chord || character.is_none()))
            {
                named
                    .or_else(|| identity_scancode(identity))
                    .map(|key| key.scancode)
                    .filter(|code| *code != 0)
            } else {
                None
            };
            Some((keysym, scancode))
        });
        if let Some((keysym, scancode)) = keys {
            let press = ClientCommand::Key {
                keysym,
                keycode: scancode,
                down: true,
            };
            if self.try_optional(press)? {
                if let Some(held) = &mut self.held {
                    held.keys.insert(identity.to_owned(), (keysym, scancode));
                }
            }
        }
        Ok(())
    }

    /// Synchronize modifiers and report whether the complete chord can be sent.
    pub fn modifiers(&mut self, current: Modifiers) -> Result<bool, TrySendFailed> {
        let Some(held) = &self.held else {
            return Ok(false);
        };
        let mut sent = held.modifiers;
        for (previous, desired, name) in [
            (&mut sent.shift, current.shift, "ShiftLeft"),
            (&mut sent.control, current.control, "ControlLeft"),
            (&mut sent.alt, current.alt, "AltLeft"),
            (&mut sent.super_key, current.super_key, "MetaLeft"),
        ] {
            if *previous == desired {
                continue;
            }
            let key = NamedKey::lookup(name).expect("named modifier");
            let keysym = key.keysym;
            let keycode = (self.session.kind == ProtocolKind::Rdp || self.physical_keys)
                .then_some(key.scancode);
            if desired {
                *previous = self.try_optional(ClientCommand::Key {
                    keysym,
                    keycode,
                    down: true,
                })?;
            } else {
                self.send_key(keysym, keycode, false)?;
                *previous = false;
            }
        }
        if let Some(held) = &mut self.held {
            held.modifiers = sent;
        }
        Ok(sent == current)
    }

    pub fn move_pointer(&mut self, point: (u16, u16)) -> Result<(), TrySendFailed> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        if held.pointer == Some(point) {
            return Ok(());
        }
        match self.session.try_send(pointer(point, held.buttons)) {
            Ok(()) => held.pointer = Some(point),
            Err(TrySendFailed::Full) => {}
            Err(error) => {
                self.held = None;
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn button(
        &mut self,
        button: Button,
        down: bool,
        point: Option<(u16, u16)>,
    ) -> Result<(), TrySendFailed> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let mask = button.mask();
        let pressed = held.buttons & mask != 0;
        if pressed == down {
            return Ok(());
        }
        let point = if down { point } else { point.or(held.pointer) };
        let Some(point) = point else { return Ok(()) };
        held.buttons ^= mask;
        held.pointer = Some(point);
        let command = pointer(point, held.buttons);
        self.send(command)
    }

    /// Wheel delta in notches, going right and up when positive.
    pub fn wheel(&mut self, point: (u16, u16), x: f32, y: f32) -> Result<(), TrySendFailed> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let vertical = wheel_steps(&mut held.wheel_remainder.1, y);
        let horizontal = wheel_steps(&mut held.wheel_remainder.0, x);
        if vertical == 0 && horizontal == 0 {
            return Ok(());
        }
        let buttons = held.buttons;
        for (steps, positive, negative) in [(vertical, 8, 16), (horizontal, 64, 32)] {
            let wheel = if steps > 0 { positive } else { negative };
            for _ in 0..steps.unsigned_abs() {
                match self
                    .session
                    .try_send_pair([pointer(point, buttons | wheel), pointer(point, buttons)])
                {
                    Ok(()) => {}
                    Err(TrySendFailed::Full) => return Ok(()),
                    Err(error) => {
                        self.held = None;
                        return Err(error);
                    }
                }
                if let Some(held) = &mut self.held {
                    held.pointer = Some(point);
                }
            }
        }
        Ok(())
    }

    pub fn apple_scroll(
        &mut self,
        (x, y): (u16, u16),
        dx: f32,
        dy: f32,
    ) -> Result<(), TrySendFailed> {
        if self.held.is_some() && dx.is_finite() && dy.is_finite() && (dx != 0. || dy != 0.) {
            self.try_optional(ClientCommand::Apple(remote_core::AppleCommand::Scroll {
                x,
                y,
                dx,
                dy,
            }))?;
        }
        Ok(())
    }

    fn try_optional(&mut self, command: ClientCommand) -> Result<bool, TrySendFailed> {
        match self.session.try_send(command) {
            Ok(()) => Ok(true),
            Err(TrySendFailed::Full) => Ok(false),
            Err(error) => {
                self.held = None;
                Err(error)
            }
        }
    }

    fn send_key(
        &mut self,
        keysym: u32,
        keycode: Option<u32>,
        down: bool,
    ) -> Result<(), TrySendFailed> {
        self.send(ClientCommand::Key {
            keysym,
            keycode,
            down,
        })
    }

    fn send(&mut self, cmd: ClientCommand) -> Result<(), TrySendFailed> {
        self.session.try_send(cmd).inspect_err(|_| {
            self.held = None;
            self.session.shutdown();
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shortcut {
    ControlAltDelete,
    AltTab,
    Super,
    AltF4,
    Escape,
}

/// Focus order for a remote sign-in prompt. A pending submission leaves
/// Cancel available, and an empty password leaves Connect disabled.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignInControl {
    Username,
    Domain,
    Password,
    Remember,
    Cancel,
    Connect,
}

impl SignInControl {
    pub fn tab(
        current: Option<Self>,
        backwards: bool,
        username: bool,
        domain: bool,
        password: bool,
    ) -> Self {
        let controls = [
            Self::Username,
            Self::Domain,
            Self::Password,
            Self::Remember,
            Self::Cancel,
            Self::Connect,
        ];
        let ready = |control: &Self| match control {
            Self::Username => username,
            Self::Domain => domain,
            Self::Password | Self::Remember | Self::Cancel => true,
            Self::Connect => password,
        };
        let current =
            current.and_then(|selected| controls.iter().position(|&item| item == selected));
        if backwards {
            controls
                .iter()
                .rev()
                .cycle()
                .skip(current.map_or(0, |index| controls.len() - index))
                .find(|control| ready(control))
                .copied()
                .unwrap_or(Self::Cancel)
        } else {
            controls
                .iter()
                .cycle()
                .skip(current.map_or(0, |index| index + 1))
                .find(|control| ready(control))
                .copied()
                .unwrap_or(Self::Cancel)
        }
    }
}
impl Shortcut {
    fn keys(self) -> &'static [&'static str] {
        match self {
            Self::ControlAltDelete => &["ControlLeft", "AltLeft", "Delete"],
            Self::AltTab => &["AltLeft", "Tab"],
            Self::Super => &["MetaLeft"],
            Self::AltF4 => &["AltLeft", "F4"],
            Self::Escape => &["Escape"],
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

fn identity_scancode(identity: &str) -> Option<&'static NamedKey> {
    let byte = *identity.as_bytes().first()?;
    if identity.len() != 1 {
        return None;
    }
    let name = if byte.is_ascii_alphabetic() {
        format!("Key{}", char::from(byte.to_ascii_uppercase()))
    } else if byte.is_ascii_digit() {
        format!("Digit{}", char::from(byte))
    } else {
        return None;
    };
    NamedKey::lookup(&name)
}

fn pointer((x, y): (u16, u16), button_mask: u16) -> ClientCommand {
    ClientCommand::Pointer { x, y, button_mask }
}

fn wheel_steps(remainder: &mut f32, amount: f32) -> i8 {
    if !amount.is_finite() {
        return 0;
    }
    let total = *remainder + amount.clamp(-8., 8.);
    let steps = total.trunc();
    *remainder = total - steps;
    steps as i8
}

/// Undo the platform's line multiplier before forwarding a wheel delta.
pub fn wheel_notches(lines: f32, lines_per_notch: u32) -> f32 {
    if lines_per_notch == 0 {
        0.
    } else {
        lines / lines_per_notch as f32
    }
}
