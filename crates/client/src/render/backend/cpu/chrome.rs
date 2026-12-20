use crate::client::client::{Client, Scrollbar};
use crate::graphics::{Colour, Pix2D, PixFont, PixMap};
use crate::render::budget::RenderLimit;
use crate::render::media::Media;
use crate::render::Renderer;

pub(super) fn begin_game(core: &mut Client, r: &mut Renderer) {
    // TS GameShell ticks `scrollCycle` each mainloop pass while the
    // mouse is held (Client.ts 2341-2343); 0/1 here is enough for the
    // held-arrow scrollbar repeat.
    core.scroll_cycle = if core.shell.mouse_button != 0 { 1 } else { 0 };
    // `apply_clientcode` (sim) defers the brightness re-gamma to the
    // renderer's texel state (task-2b bridge); the texture averages the
    // sim's `finish_build` reads are refreshed with it.
    if let Some(brightness) = core.pending_brightness.take() {
        r.pix3d.init_texture_palettes(brightness);
        r.pix3d.refresh_texture_averages();
        core.tex_average = r.pix3d.tex_average;
    }
    // TS `buildMinimenu` (hover walk + menu options) runs from
    // `other_overlays` when no menu is open (Client.ts 4865-4867),
    // ahead of this frame's side/chat draws.
    r.prepare_game(core);
    if core.fullscreen_interface_id_0 != -1 {
        return;
    }

    // J274 Client.java:10948-10950 redraws chat every frame while a
    // tutorial message is pending; publish the flag before CPU chrome.
    if !core.revision().is_377() && core.tut_com_message.is_some() {
        core.redraw_chat = true;
    }

    if core.redraw_frame {
        redraw_game_frame(core, r);
    }
}

fn redraw_game_frame(core: &mut Client, r: &mut Renderer) {
    core.redraw_frame = false;
    blit_game_chrome_strips(&r.media, &mut r.draw_area);

    core.redraw_icons = true;
    core.redraw_side = true;
    core.redraw_chat = true;
    core.redraw_chat_mode = true;

    if core.scene_state != 2 {
        if let Some(g) = &r.area_game {
            g.blit_into(&mut r.draw_area, 4, 4);
        }
        if let Some(m) = &r.area_map {
            m.blit_into(&mut r.draw_area, 550, 4);
        }
        // Map under chrome: `area_backvmid1` (34×156 at (516, 4))
        // borders the 172×156 rect. In the 274 layout the strips do
        // not overlap it, so this re-blit is a no-op guard that
        // keeps an opaque `area_map` from covering the chrome.
        if let Some(b) = &r.media.area_backvmid1 {
            b.blit_into(&mut r.draw_area, 516, 4);
        }
    }
    if core.revision().is_377() {
        core.redraw_frame_packet_377();
    }
}

fn blit_game_chrome_strips(media: &Media, draw_area: &mut PixMap) {
    let strips = [
        (&media.area_backleft1, 0, 4),
        (&media.area_backleft2, 0, 357),
        (&media.area_backright1, 722, 4),
        (&media.area_backright2, 743, 205),
        (&media.area_backtop1, 0, 0),
        (&media.area_backvmid1, 516, 4),
        (&media.area_backvmid2, 516, 205),
        (&media.area_backvmid3, 496, 357),
        (&media.area_backhmid2, 0, 338),
    ];
    for (strip, x, y) in strips {
        if let Some(map) = strip {
            map.blit_into(draw_area, x, y);
        }
    }
}

pub(super) fn draw_game_chrome(core: &mut Client, r: &mut Renderer) -> Result<(), RenderLimit> {
    draw_side_panel(core, r)?;
    draw_chat_panel(core, r)?;
    draw_minimap_panel(core, r);
    draw_icon_strip(core, r);
    if core.redraw_chat_mode {
        core.redraw_chat_mode = false;
        draw_chat_mode_bar(core, r);
    }
    // TS 4169: `worldUpdateNum = 0` at the end of the drawn frame.
    core.world_update_num = 0;
    Ok(())
}

fn draw_side_panel(core: &mut Client, r: &mut Renderer) -> Result<(), RenderLimit> {
    // TS 3924-3926: an open side minimenu redraws the side panel every
    // frame so the hover-highlighted option rows track the pointer.
    if core.is_menu_open && core.menu_area == 1 {
        core.redraw_side = true;
    }

    // `sideModalId`/`animateInterface` redrawSide trigger (TS 3931-3937).
    if !core.hosted_animation_cycles
        && core.side_modal_id != -1
        && Renderer::animate_interface(core, core.side_modal_id, core.world_update_num)
    {
        core.redraw_side = true;
    }

    // TS 3935-3941: the OP_HELD outline and the in-flight obj drag
    // redraw the side panel every frame.
    if core.selected_area == 2 || core.obj_drag_area == 2 {
        core.redraw_side = true;
    }

    if core.redraw_side {
        r.draw_side(core)?;
        core.redraw_side = false;
    }
    Ok(())
}

fn update_chat_scrollbar(core: &mut Client) {
    // TS 3948-3967: with no chat modal the chat scrollbar is live. The
    // held-arrow step goes through `chat_interface` (a synthetic IfType,
    // `com_id` -1), then `chat_scroll_pos` is re-derived from it.
    core.chat_interface.scroll_pos = core.chat_scroll_height - core.chat_scroll_pos - 77;
    core.chat_interface.scroll_height = core.chat_scroll_height;
    if core.shell.mouse_x > 448 && core.shell.mouse_x < 560 && core.shell.mouse_y > 332 {
        core.do_scrollbar(
            core.shell.mouse_x - 17,
            core.shell.mouse_y - 357,
            Scrollbar {
                left: 463,
                top: 0,
                height: 77,
                scrollable_height: core.chat_scroll_height,
            },
            false,
            -1,
        );
    }
    let mut offset = core.chat_scroll_height - core.chat_interface.scroll_pos - 77;
    if offset < 0 {
        offset = 0;
    }
    if offset > core.chat_scroll_height - 77 {
        offset = core.chat_scroll_height - 77;
    }
    if core.chat_scroll_pos != offset {
        core.chat_scroll_pos = offset;
        core.redraw_chat = true;
    }
}

fn draw_chat_panel(core: &mut Client, r: &mut Renderer) -> Result<(), RenderLimit> {
    if core.chat_modal_id == -1 {
        update_chat_scrollbar(core);
    }

    // `chatModalId`/`animateInterface` redrawChat trigger (TS 3966-3971).
    if !core.hosted_animation_cycles
        && core.chat_modal_id != -1
        && Renderer::animate_interface(core, core.chat_modal_id, core.world_update_num)
    {
        core.redraw_chat = true;
    }

    // TS 3977-3982, 3989-3991: the OP_HELD outline, the in-flight obj drag,
    // and an open chat minimenu redraw the chat panel every frame.
    if core.selected_area == 3
        || core.obj_drag_area == 3
        || (core.is_menu_open && core.menu_area == 2)
    {
        core.redraw_chat = true;
    }

    if core.redraw_chat {
        r.draw_chat(core)?;
        core.redraw_chat = false;
    }
    Ok(())
}

fn draw_minimap_panel(core: &mut Client, r: &mut Renderer) {
    // `minimapDraw` (11279) into `area_map`, then the (550, 4) blit
    // (TS 3999-4001), then the chrome re-blit guard (see the
    // `redraw_frame` path above).
    if core.scene_state != 2 {
        return;
    }
    r.minimap_draw(core);
    if let Some(m) = &r.area_map {
        m.blit_into(&mut r.draw_area, 550, 4);
    }
    if let Some(b) = &r.media.area_backvmid1 {
        b.blit_into(&mut r.draw_area, 516, 4);
    }
}

fn draw_icon_strip(core: &mut Client, r: &mut Renderer) {
    // `tutFlashIcon !== -1` redrawIcons trigger (TS 4003-4004).
    if core.tut_flash_icon != -1 {
        core.redraw_icons = true;
    }

    if core.redraw_icons {
        r.draw_icons(core);
        core.redraw_icons = false;
    }
}

fn chat_mode_label(mode: i32, allow_hide: bool) -> (&'static str, i32) {
    match mode {
        1 => ("Friends", Colour::YELLOW),
        2 => ("Off", Colour::RED),
        3 if allow_hide => ("Hide", Colour::CYAN),
        _ => ("On", Colour::GREEN),
    }
}

fn draw_chat_mode_bar(core: &Client, r: &mut Renderer) {
    // TS (4122): the chat mode buttons on `backbase1`, blitted at (0, 453).
    if let Some(base) = r.area_backbase1.as_mut() {
        let mut surface = Pix2D::with_pixels(&mut base.pixels, base.width, base.height);
        if let Some(backbase1) = &r.media.backbase1 {
            backbase1.plot_sprite(&mut surface, 0, 0);
        }
        if let Some(p12) = r.media.p12.as_ref() {
            draw_chat_mode_labels(&mut surface, p12, core);
        }
    }
    if let Some(base) = &r.area_backbase1 {
        base.blit_into(&mut r.draw_area, 0, 453);
    }
}

fn draw_chat_mode_labels(surface: &mut Pix2D<'_>, p12: &PixFont, core: &Client) {
    let trade_title = if core.revision().is_377() {
        "Trade/compete"
    } else {
        "Trade/duel"
    };
    let modes = [
        (
            "Public chat",
            55,
            chat_mode_label(core.chat_public_mode, true),
        ),
        (
            "Private chat",
            184,
            chat_mode_label(core.chat_private_mode, false),
        ),
        (
            trade_title,
            324,
            chat_mode_label(core.chat_trade_mode, false),
        ),
    ];
    for (title, x, (label, rgb)) in modes {
        p12.centre_string_tag(surface, title, x, 28, Colour::WHITE, true);
        p12.centre_string_tag(surface, label, x, 41, rgb, true);
    }
    p12.centre_string_tag(surface, "Report abuse", 458, 33, Colour::WHITE, true);
}
