//! N_Menu.dll: menu bars, pop-up menus and tool windows around a GameMaker 8 window (I Wanna Be The Brothers has a
//! menu bar like an emulator's). Written after how games use its functions and what Windows' menus do; nothing is
//! taken from the extension itself.
//!
//! There's no window frame to put a menu on here, so the menus are only remembered: what a game sets can be read
//! again, and nobody ever chooses anything.

use super::{real, reals, text, Table};
use crate::{
    game::Game,
    gml::{Function, Value},
};

#[derive(Default)]
struct Item {
    text: Vec<u8>,
    checked: bool,
    disabled: bool,
}

#[derive(Default)]
struct Menu {
    /// The items' numbers
    items: Vec<u32>,
    default: Option<u32>,
}

#[derive(Default)]
pub struct State {
    menus: Table<Menu>,
    /// The items of all menus, since a choice is told by the item's number alone
    items: Table<Item>,
}

/// The function of the DLL with this name
pub fn lookup(sym: &str) -> Option<Function> {
    Some(match sym {
        "N_Menu_Init" | "N_Menu_CleanUp" | "N_Menu_SetGmWindowHandle" | "N_Menu_AttachMenuBar" => reals!(|| 1.0),
        "N_Menu_CreateMenuBar" | "N_Menu_CreatePopupMenu" => {
            Function::Engine(|game, _| Ok(game.gm82.menus.menus.add(Menu::default()).into()))
        },
        "N_Menu_DestroyMenu" => Function::Engine(|game, args| {
            let menus = &mut game.gm82.menus;
            let menu = menus.menus.remove(real(args, 0));
            Ok(menu.map(|menu| menu.items.iter().for_each(|&id| drop(menus.items.remove(id.into())))).is_some().into())
        }),
        "N_Menu_AddItem" => Function::Engine(|game, args| add(game, real(args, 0), text(args, 1))),
        "N_Menu_AddMenu" => Function::Engine(|game, args| add(game, real(args, 0), text(args, 2))),
        "N_Menu_AddSeparator" => Function::Engine(|game, args| add(game, real(args, 0), b"")),
        "N_Menu_RemoveItem" => Function::Engine(|game, args| {
            let menus = &mut game.gm82.menus;
            if let Some(menu) = menus.menus.get_mut(real(args, 0)) {
                menu.items.retain(|&id| f64::from(id) != real(args, 1));
            }
            Ok(menus.items.remove(real(args, 1)).is_some().into())
        }),

        "N_Menu_ItemGetText" => Function::Volatile(|game, args| {
            Ok(item(game, args).map_or("".into(), |item| Value::from(item.text.clone())))
        }),
        "N_Menu_ItemSetText" => Function::Engine(|game, args| {
            let new = text(args, 2).to_vec();
            Ok(change(game, args, |item| item.text = new))
        }),
        "N_Menu_ItemGetChecked" => {
            Function::Volatile(|game, args| Ok(item(game, args).map_or(false, |item| item.checked).into()))
        },
        "N_Menu_ItemSetChecked" => Function::Engine(|game, args| {
            let checked = real(args, 2) != 0.0;
            Ok(change(game, args, |item| item.checked = checked))
        }),
        "N_Menu_ItemGetDisabled" => {
            Function::Volatile(|game, args| Ok(item(game, args).map_or(false, |item| item.disabled).into()))
        },
        "N_Menu_ItemSetDisabled" => Function::Engine(|game, args| {
            let disabled = real(args, 2) != 0.0;
            Ok(change(game, args, |item| item.disabled = disabled))
        }),
        // The menu, the first and the last item of the group, and the one that gets the dot
        "N_Menu_ItemSetRadioSelected" => Function::Engine(|game, args| {
            let (first, last, selected) = (real(args, 1), real(args, 2), real(args, 3));
            for (&id, item) in &mut game.gm82.menus.items.all {
                if (first..=last).contains(&id.into()) {
                    item.checked = f64::from(id) == selected;
                }
            }
            Ok(1.0.into())
        }),
        // -1 is what Windows says for a menu without a default item
        "N_Menu_ItemGetDefault" => Function::Volatile(|game, args| {
            let default = game.gm82.menus.menus.get(real(args, 0)).and_then(|menu| menu.default);
            Ok(default.map_or(-1.0, f64::from).into())
        }),
        "N_Menu_ItemSetDefault" => Function::Engine(|game, args| {
            let menu = game.gm82.menus.menus.get_mut(real(args, 0));
            Ok(menu.map(|menu| menu.default = Some(real(args, 1) as u32)).is_some().into())
        }),

        // Nothing was chosen
        "N_Menu_CheckMenus" | "N_Menu_ShowPopupMenu" => reals!(|| 0.0),
        // Without a menu bar the window is no higher
        "N_Menu_GetMenuBarHeight" => reals!(|| 0.0),
        "N_Menu_GetMaxBitmapItemWidth" | "N_Menu_GetMaxBitmapItemHeight" => reals!(|| 15.0),
        "N_Menu_LoadBitmap" | "N_Menu_DestroyBitmap" | "N_Menu_ItemSetBitmap" => reals!(|| 1.0),
        "N_Menu_CreateToolWindow1" | "N_Menu_CreateToolWindow2" | "N_Menu_DestroyToolWindow"
        | "N_Menu_GetToolWindowExists" | "N_Menu_GetToolWindowDragStyle" | "N_Menu_SetToolWindowDragStyle" => {
            reals!(|| 0.0)
        },
        _ => return None,
    })
}

/// Puts an item at the end of a menu and gives its number, 0 if there's no such menu
fn add(game: &mut Game, menu: f64, text: &[u8]) -> crate::gml::Result<Value> {
    let menus = &mut game.gm82.menus;
    let Some(menu) = menus.menus.get_mut(menu) else { return Ok(0.0.into()) };
    let id = menus.items.add(Item { text: text.to_vec(), ..Default::default() });
    menu.items.push(id);
    Ok(id.into())
}

/// The item that the second argument says; the first is its menu
fn item<'a>(game: &'a Game, args: &[Value]) -> Option<&'a Item> {
    game.gm82.menus.items.get(real(args, 1))
}

/// Changes that item. Whether there is one is the function's result.
fn change(game: &mut Game, args: &[Value], change: impl FnOnce(&mut Item)) -> Value {
    game.gm82.menus.items.get_mut(real(args, 1)).map(change).is_some().into()
}
