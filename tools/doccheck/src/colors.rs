//! The color table (`apps/colors.toml`) and the files generated from it: the Apple apps'
//! `Theme`, Android's palette and color resources, the Windows app's `Theme` and brushes, the
//! panel's CSS variables and theme color. `cargo run -p rivulet-doccheck --bin colors` writes them; the `colors` test checks them and rejects color literals written anywhere else.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// The table, relative to the repository root.
pub const TABLE: &str = "apps/colors.toml";
/// The command that regenerates every output.
pub const COMMAND: &str = "cargo run -p rivulet-doccheck --bin colors";

pub const SWIFT: &str = "apps/macos/Sources/RivuletViews/Colors.gen.swift";
/// The colors the gradient setting moves, apart: a target without the setting takes the rest.
pub const SWIFT_WASH: &str = "apps/macos/Sources/RivuletViews/WashColors.gen.swift";
pub const KOTLIN: &str = "apps/android/app/src/main/kotlin/dev/rivulet/app/ui/Colors.gen.kt";
pub const ANDROID_LIGHT: &str = "apps/android/app/src/main/res/values/colors.xml";
pub const ANDROID_DARK: &str = "apps/android/app/src/main/res/values-night/colors.xml";
pub const CSHARP: &str = "apps/windows/App/Colors.gen.cs";
pub const XAML: &str = "apps/windows/App/Colors.gen.xaml";
pub const CSS: &str = "panel/src/colors.gen.css";
/// Not generated as a whole: the generator owns its `theme-color` values (the panel's page).
pub const PANEL_HTML: &str = "panel/index.html";

/// Where a color is generated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Client {
    Apple,
    Android,
    Windows,
    Panel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Meaning,
    General,
}

/// A resolved value: sRGB bytes and an opacity from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub rgb: u32,
    pub alpha: f64,
}

/// What the gradient setting does with a color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wash {
    /// Moves it, over the surface of this name.
    Over(String),
    /// Offers it.
    Preset,
}

#[derive(Debug, Clone)]
pub struct Color {
    pub name: String,
    pub kind: Kind,
    pub meaning: String,
    pub light: Rgba,
    pub dark: Rgba,
    /// As written in the table.
    pub light_source: String,
    pub dark_source: String,
    pub clients: Vec<Client>,
    pub resource: bool,
    pub wash: Option<Wash>,
}

impl Color {
    pub fn on(&self, client: Client) -> bool {
        self.clients.contains(&client)
    }
}

/// Reads and checks the table.
pub fn load(root: &Path) -> Result<Vec<Color>, String> {
    let text =
        std::fs::read_to_string(root.join(TABLE)).map_err(|e| format!("read {TABLE}: {e}"))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Vec<Color>, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("{TABLE}: {e}"))?;
    let entries = table
        .get("color")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("{TABLE}: no [[color]] entries"))?;
    if let Some(key) = table.keys().find(|k| *k != "color") {
        return Err(format!("{TABLE}: unknown top-level key `{key}`"));
    }
    let mut colors: Vec<Color> = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let at = |what: &str| format!("{TABLE}: color #{}: {what}", i + 1);
        let entry = entry.as_table().ok_or_else(|| at("not a table"))?;
        for key in entry.keys() {
            if ![
                "name", "kind", "meaning", "light", "dark", "clients", "resource", "wash",
            ]
            .contains(&key.as_str())
            {
                return Err(at(&format!("unknown key `{key}`")));
            }
        }
        let text = |key: &str| {
            entry
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .ok_or_else(|| at(&format!("`{key}` must be a string")))
        };
        let name = text("name")?;
        let at = |what: &str| format!("{TABLE}: `{name}`: {what}");
        let mut chars = name.chars();
        if !chars.next().is_some_and(|c| c.is_ascii_lowercase())
            || !chars.all(|c| c.is_ascii_alphanumeric())
        {
            return Err(at("the name must be camelCase"));
        }
        if colors.iter().any(|c| c.name == name) {
            return Err(at("defined twice"));
        }
        let kind = match text("kind")?.as_str() {
            "meaning" => Kind::Meaning,
            "general" => Kind::General,
            other => {
                return Err(at(&format!(
                    "kind `{other}` is neither `meaning` nor `general`"
                )));
            }
        };
        let meaning = text("meaning")?;
        if meaning.trim().is_empty() || meaning.contains('|') || meaning.contains('\n') {
            return Err(at("the meaning must be one line without `|`"));
        }
        let clients = match entry.get("clients") {
            None => vec![
                Client::Apple,
                Client::Android,
                Client::Windows,
                Client::Panel,
            ],
            Some(v) => {
                let list = v.as_array().ok_or_else(|| at("`clients` must be a list"))?;
                let mut clients = Vec::new();
                for c in list {
                    clients.push(match c.as_str() {
                        Some("apple") => Client::Apple,
                        Some("android") => Client::Android,
                        Some("windows") => Client::Windows,
                        Some("panel") => Client::Panel,
                        _ => return Err(at(&format!("unknown client {c}"))),
                    });
                }
                clients.sort();
                clients.dedup();
                if clients.is_empty() {
                    return Err(at("`clients` is empty"));
                }
                clients
            }
        };
        let resource = match entry.get("resource") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| at("`resource` must be true or false"))?,
        };
        if resource && !clients.contains(&Client::Android) {
            return Err(at("a resource must be generated for android"));
        }
        let wash = match entry.get("wash").map(|v| v.as_str()) {
            None => None,
            Some(Some("preset")) => Some(Wash::Preset),
            Some(Some(over)) if over == name => Some(Wash::Over(name.clone())),
            Some(Some(over)) => {
                // The surface is one of its own, and generated wherever the color is.
                let own = Some(Wash::Over(over.to_owned()));
                if !colors
                    .iter()
                    .any(|c| c.name == over && c.wash == own && clients.iter().all(|x| c.on(*x)))
                {
                    return Err(at(&format!("`wash`: `{over}` is no surface above")));
                }
                own
            }
            Some(None) => return Err(at("`wash` must be a string")),
        };
        let light_source = text("light")?;
        let dark_source = text("dark")?;
        let light = value(&light_source, &colors, false).map_err(|e| at(&e))?;
        let dark = value(&dark_source, &colors, true).map_err(|e| at(&e))?;
        colors.push(Color {
            name,
            kind,
            meaning,
            light,
            dark,
            light_source,
            dark_source,
            clients,
            resource,
            wash,
        });
    }
    Ok(colors)
}

/// `#rrggbb`, a name above, either with an optional `N%`.
fn value(text: &str, above: &[Color], dark: bool) -> Result<Rgba, String> {
    let mut parts = text.split_whitespace();
    let base = parts.next().ok_or("empty value")?;
    let alpha = match parts.next() {
        None => 1.0,
        Some(p) => {
            let n: f64 = p
                .strip_suffix('%')
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| format!("`{p}` is not an opacity like `8%`"))?;
            if !(0.0..=100.0).contains(&n) {
                return Err(format!("opacity `{p}` is out of range"));
            }
            n / 100.0
        }
    };
    if parts.next().is_some() {
        return Err(format!("`{text}` has more than a color and an opacity"));
    }
    if let Some(hex) = base.strip_prefix('#') {
        if hex.len() != 6
            || !hex.bytes().all(|b| b.is_ascii_hexdigit())
            || hex != hex.to_ascii_lowercase()
        {
            return Err(format!("`{base}` is not lowercase #rrggbb"));
        }
        return Ok(Rgba {
            rgb: u32::from_str_radix(hex, 16).expect("checked"),
            alpha,
        });
    }
    let referred = above
        .iter()
        .find(|c| c.name == base)
        .ok_or_else(|| format!("`{base}` is neither #rrggbb nor a color above"))?;
    let v = if dark { referred.dark } else { referred.light };
    Ok(Rgba {
        rgb: v.rgb,
        alpha: v.alpha * alpha,
    })
}

/// Every generated file with its contents. `html` is the current
/// `panel/index.html`, whose theme colors are replaced.
pub fn render(colors: &[Color], html: &str) -> Result<BTreeMap<&'static str, String>, String> {
    let mut out = BTreeMap::new();
    out.insert(SWIFT, swift(colors));
    out.insert(SWIFT_WASH, swift_wash(colors));
    out.insert(KOTLIN, kotlin(colors));
    out.insert(ANDROID_LIGHT, android_resources(colors, false));
    out.insert(ANDROID_DARK, android_resources(colors, true));
    out.insert(CSHARP, csharp(colors));
    out.insert(XAML, xaml(colors));
    out.insert(CSS, css(colors));
    out.insert(PANEL_HTML, theme_color(colors, html)?);
    Ok(out)
}

fn header(comment: &str) -> String {
    format!("{comment} Generated from {TABLE} by `{COMMAND}`; do not edit.\n")
}

/// `0.08`, `0.035`, `1`.
fn number(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_owned()
}

fn hex(v: Rgba) -> String {
    format!("{:06x}", v.rgb)
}

fn swift(colors: &[Color]) -> String {
    let mut s = header("//");
    s.push_str(
        "// What each color means: apps/colors.toml.

import SwiftUI
#if canImport(AppKit)
import AppKit
typealias PlatformColor = NSColor
#else
import UIKit
typealias PlatformColor = UIColor
#endif

/// The color table's colors, each with its light and dark value. Window chrome, sidebar,
/// toolbar and controls are the system's own.
public enum Theme {
",
    );
    for c in colors
        .iter()
        .filter(|c| c.on(Client::Apple) && c.wash.is_none())
    {
        let rgb = |v: Rgba| format!("rgb({})", swift_value(v));
        let _ = writeln!(
            s,
            "    public static let {} = pair({}, {})",
            c.name,
            rgb(c.light),
            rgb(c.dark)
        );
    }
    s.push_str(
        "
    static func rgb(_ hex: UInt32, _ alpha: Double = 1) -> PlatformColor {
        let (r, g, b) = (CGFloat((hex >> 16) & 0xff) / 255, CGFloat((hex >> 8) & 0xff) / 255, CGFloat(hex & 0xff) / 255)
        #if canImport(AppKit)
        return NSColor(srgbRed: r, green: g, blue: b, alpha: alpha)
        #else
        return UIColor(red: r, green: g, blue: b, alpha: alpha)
        #endif
    }

    /// A color that follows the appearance it is drawn in.
    static func pair(_ light: PlatformColor, _ dark: PlatformColor) -> Color {
        #if canImport(AppKit)
        Color(
            nsColor: NSColor(name: nil) { appearance in
                appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
            })
        #else
        Color(uiColor: UIColor { $0.userInterfaceStyle == .dark ? dark : light })
        #endif
    }
}
",
    );
    s
}

/// `0x498ce0`, `0x498ce0, 0.055`.
fn swift_value(v: Rgba) -> String {
    if v.alpha == 1.0 {
        format!("0x{}", hex(v))
    } else {
        format!("0x{}, {}", hex(v), number(v.alpha))
    }
}

fn swift_wash(colors: &[Color]) -> String {
    let mut s = header("//");
    s.push_str(
        "// What each color means: apps/colors.toml.

import SwiftUI

/// The colors the gradient setting moves (`Wash`), as the table has them.
public enum WashColor: String, CaseIterable, Sendable {
",
    );
    let apple = || colors.iter().filter(|c| c.on(Client::Apple));
    let over = |c: &Color| match &c.wash {
        Some(Wash::Over(surface)) => Some(surface.clone()),
        _ => None,
    };
    let moved: Vec<(&Color, String)> = apple().filter_map(|c| Some((c, over(c)?))).collect();
    let names = |list: &[&str]| format!("    case {}\n", list.join(", "));
    s.push_str(&names(
        &moved
            .iter()
            .map(|(c, _)| c.name.as_str())
            .collect::<Vec<_>>(),
    ));
    s.push_str(
        "
    var source: WashSource {
        switch self {
",
    );
    for (c, surface) in &moved {
        let _ = writeln!(
            s,
            "        case .{}: .init(light: .init({}), dark: .init({}), over: .{surface})",
            c.name,
            swift_value(c.light),
            swift_value(c.dark)
        );
    }
    s.push_str(
        "        }
    }
}

/// The colors the gradient setting offers; the table is written in the first.
public enum WashPreset: String, CaseIterable, Sendable {
",
    );
    let presets: Vec<&Color> = apple().filter(|c| c.wash == Some(Wash::Preset)).collect();
    s.push_str(&names(
        &presets.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
    ));
    s.push_str(
        "
    public var rgb: UInt32 {
        switch self {
",
    );
    for c in &presets {
        let _ = writeln!(s, "        case .{}: 0x{}", c.name, hex(c.light));
    }
    s.push_str(
        "        }
    }
}

@MainActor extension Theme {
",
    );
    for (c, _) in &moved {
        let _ = writeln!(
            s,
            "    public static var {0}: Color {{ WashSetting.shared[.{0}] }}",
            c.name
        );
    }
    s.push_str("}\n");
    s
}

fn kotlin(colors: &[Color]) -> String {
    let (presets, android): (Vec<&Color>, Vec<&Color>) = colors
        .iter()
        .filter(|c| c.on(Client::Android))
        .partition(|c| c.wash == Some(Wash::Preset));
    let mut s = header("//");
    s.push_str(
        "// What each color means: apps/colors.toml.
package dev.rivulet.app.ui

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.Color

/** The color table's colors for one appearance: [LightPalette] or [DarkPalette]. */
@Immutable
data class Palette(
",
    );
    for c in &android {
        let _ = writeln!(s, "    val {}: Color,", c.name);
    }
    s.push_str(")\n\nprivate fun rgb(hex: Long, alpha: Float = 1f) = Color(0xFF000000 or hex).copy(alpha = alpha)\n");
    for (name, dark) in [("LightPalette", false), ("DarkPalette", true)] {
        let _ = writeln!(s, "\nval {name} = Palette(");
        for c in &android {
            let v = if dark { c.dark } else { c.light };
            let value = if v.alpha == 1.0 {
                format!("rgb(0x{})", hex(v))
            } else {
                format!("rgb(0x{}, {}f)", hex(v), number(v.alpha))
            };
            let _ = writeln!(s, "    {} = {value},", c.name);
        }
        s.push_str(")\n");
    }
    s.push_str(
        "
/** The colors the gradient setting moves, each made anew from itself and the surface it rises from. */
internal inline fun Palette.moved(move: (color: Color, over: Color) -> Color): Palette = copy(
",
    );
    for c in &android {
        if let Some(Wash::Over(surface)) = &c.wash {
            let _ = writeln!(s, "    {0} = move({0}, {surface}),", c.name);
        }
    }
    s.push_str(
        ")

/** The colors the gradient setting offers; the palettes are written in the first. */
internal val WashPresets = listOf(
",
    );
    for c in &presets {
        let _ = writeln!(s, "    0x{},", hex(c.light));
    }
    s.push_str(")\n");
    s
}

fn snake(name: &str) -> String {
    let mut s = String::new();
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            s.push('_');
            s.push(ch.to_ascii_lowercase());
        } else {
            s.push(ch);
        }
    }
    s
}

fn kebab(name: &str) -> String {
    snake(name).replace('_', "-")
}

/// The Android resource name of a color: `templateInk` is `@color/template_ink`.
pub fn resource_name(name: &str) -> String {
    snake(name)
}

/// The panel's CSS variable of a color: `accentText` is `--accent-text`.
pub fn css_name(name: &str) -> String {
    format!("--{}", kebab(name))
}

fn android_resources(colors: &[Color], dark: bool) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    // A comment in XML may not contain `--`, so the command is in the table.
    let _ = writeln!(
        s,
        "<!-- Generated from {TABLE}; do not edit. {TABLE} says how to regenerate. -->"
    );
    s.push_str("<resources>\n");
    for c in colors.iter().filter(|c| c.resource) {
        let v = if dark { c.dark } else { c.light };
        let alpha = (v.alpha * 255.0).round() as u32;
        let _ = writeln!(
            s,
            "    <color name=\"{}\">#{alpha:02X}{:06X}</color>",
            resource_name(&c.name),
            v.rgb
        );
    }
    s.push_str("</resources>\n");
    s
}

/// `accentText` as `AccentText`.
fn pascal(name: &str) -> String {
    name[..1].to_ascii_uppercase() + &name[1..]
}

/// `#AARRGGBB`, as XAML writes a color.
fn argb(v: Rgba) -> String {
    format!("{:02x}{:06x}", (v.alpha * 255.0).round() as u32, v.rgb)
}

fn csharp(colors: &[Color]) -> String {
    let mut s = header("//");
    s.push_str(
        "// What each color means: apps/colors.toml.
namespace Rivulet.App;

/// <summary>The color table's colors, each with its light and dark value.</summary>
public static partial class Theme
{
",
    );
    for c in colors.iter().filter(|c| c.on(Client::Windows)) {
        let _ = writeln!(
            s,
            "    public static readonly Tint {} = new(0x{}, 0x{});",
            pascal(&c.name),
            argb(c.light),
            argb(c.dark)
        );
    }
    s.push_str("}\n");
    s
}

fn xaml(colors: &[Color]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "<!-- Generated from {TABLE}; do not edit. {TABLE} says how to regenerate. -->"
    );
    s.push_str(
        "<ResourceDictionary
    xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml/presentation\"
    xmlns:x=\"http://schemas.microsoft.com/winfx/2006/xaml\">
    <ResourceDictionary.ThemeDictionaries>
",
    );
    for (key, dark) in [("Light", false), ("Default", true)] {
        let _ = writeln!(s, "        <ResourceDictionary x:Key=\"{key}\">");
        for c in colors.iter().filter(|c| c.on(Client::Windows)) {
            let _ = writeln!(
                s,
                "            <SolidColorBrush x:Key=\"{}Brush\" Color=\"#{}\" />",
                pascal(&c.name),
                argb(if dark { c.dark } else { c.light })
            );
        }
        s.push_str("        </ResourceDictionary>\n");
    }
    s.push_str("    </ResourceDictionary.ThemeDictionaries>\n</ResourceDictionary>\n");
    s
}

fn css_value(v: Rgba) -> String {
    if v.alpha == 1.0 {
        format!("#{}", hex(v))
    } else {
        let (r, g, b) = (v.rgb >> 16, (v.rgb >> 8) & 0xff, v.rgb & 0xff);
        format!("rgba({r}, {g}, {b}, {})", number(v.alpha))
    }
}

fn css(colors: &[Color]) -> String {
    let panel: Vec<&Color> = colors.iter().filter(|c| c.on(Client::Panel)).collect();
    let mut s = header("/*").replace('\n', " */\n");
    s.push_str("/* What each color means: apps/colors.toml. Dark unless the system asks for light. */\n:root {\n");
    for c in &panel {
        let _ = writeln!(s, "  {}: {};", css_name(&c.name), css_value(c.dark));
    }
    s.push_str("}\n\n@media (prefers-color-scheme: light) {\n  :root {\n");
    for c in &panel {
        let _ = writeln!(s, "    {}: {};", css_name(&c.name), css_value(c.light));
    }
    s.push_str("  }\n}\n");
    s
}

/// `panel/index.html` with its `theme-color` values set to the panel's page color.
fn theme_color(colors: &[Color], html: &str) -> Result<String, String> {
    let page = colors
        .iter()
        .find(|c| c.name == "panelPage")
        .ok_or("the table has no `panelPage` for the panel's theme color")?;
    let mut found = 0;
    let mut out = String::new();
    for line in html.split_inclusive('\n') {
        if line.contains("name=\"theme-color\"") {
            let value = if line.contains("prefers-color-scheme: dark") {
                page.dark
            } else if line.contains("prefers-color-scheme: light") {
                page.light
            } else {
                return Err(format!(
                    "{PANEL_HTML}: a theme-color without a color scheme"
                ));
            };
            let start = line
                .find("content=\"")
                .ok_or_else(|| format!("{PANEL_HTML}: theme-color without content"))?
                + 9;
            let end = start
                + line[start..]
                    .find('"')
                    .ok_or_else(|| format!("{PANEL_HTML}: unterminated content"))?;
            out.push_str(&line[..start]);
            out.push_str(&css_value(value));
            out.push_str(&line[end..]);
            found += 1;
        } else {
            out.push_str(line);
        }
    }
    if found != 2 {
        return Err(format!(
            "{PANEL_HTML}: expected a dark and a light theme-color, found {found}"
        ));
    }
    Ok(out)
}
