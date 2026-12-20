use crate::client::client::Client;
use crate::graphics::{Colour, Pix2D, Pix8, PixFont};
use crate::render::Renderer;
use crate::util::JString;

const TITLE_BOX_W: i32 = 360;
const TITLE_BOX_H: i32 = 200;

struct TitleBoxAssets<'a> {
    button: Option<&'a Pix8>,
    b12: Option<&'a PixFont>,
    p11: Option<&'a PixFont>,
}

pub(super) fn begin_title(core: &mut Client, r: &mut Renderer) {
    if !core.ingame && core.redraw_frame {
        r.unload_title();
        r.draw_area.fill(0);
    }
    r.prepare_title(core);
}

pub(super) fn draw_title_chrome(core: &mut Client, r: &mut Renderer) {
    draw_title_box(core, r);

    if let Some(t4) = &r.image_title4 {
        t4.blit_into(&mut r.draw_area, 202, 171);
    }

    if core.redraw_frame {
        core.redraw_frame = false;
        blit_title_frame_regions(r);
    }

    // TitleFlames.ts drawFlames: the torch columns redraw every frame
    // (TS PixMap.draw onto the canvas). Inactive flames still blit the
    // JPEG background that loadTitleBackground plotted into 0/1.
    r.tick_title_flames(core);
    if let Some(t0) = &r.image_title0 {
        t0.blit_into(&mut r.draw_area, 0, 0);
    }
    if let Some(t1) = &r.image_title1 {
        t1.blit_into(&mut r.draw_area, 637, 0);
    }
}

fn blit_title_frame_regions(r: &mut Renderer) {
    let regions = [
        (&r.image_title2, 128, 0),
        (&r.image_title3, 202, 371),
        (&r.image_title5, 0, 265),
        (&r.image_title6, 562, 265),
        (&r.image_title7, 128, 171),
        (&r.image_title8, 562, 171),
    ];
    for (region, x, y) in regions {
        if let Some(map) = region {
            map.blit_into(&mut r.draw_area, x, y);
        }
    }
}

fn draw_title_box(core: &Client, r: &mut Renderer) {
    let Some(map4) = r.image_title4.as_mut() else {
        return;
    };
    let mut surface = Pix2D::with_pixels(&mut map4.pixels, TITLE_BOX_W, TITLE_BOX_H);
    if let Some(titlebox) = &r.image_titlebox {
        titlebox.plot_sprite(&mut surface, 0, 0);
    }
    let assets = TitleBoxAssets {
        button: r.image_titlebutton.as_ref(),
        b12: r.media.b12.as_ref(),
        p11: r.media.p11.as_ref(),
    };

    if let Some(label) = core.hosted_title_label() {
        draw_hosted_title(&mut surface, core, &assets, label);
    } else if core.loginscreen == 0 {
        draw_welcome_title(&mut surface, core, &assets);
    } else if core.loginscreen == 2 {
        draw_credentials_title(&mut surface, core, &assets);
    } else if core.loginscreen == 3 {
        draw_create_account_title(&mut surface, &assets);
    }
}

fn draw_title_button(
    surface: &mut Pix2D<'_>,
    assets: &TitleBoxAssets<'_>,
    label: &str,
    x: i32,
    y: i32,
) {
    if let Some(button) = assets.button {
        button.plot_sprite(surface, x - 73, y - 20);
    }
    if let Some(b12) = assets.b12 {
        b12.centre_string_tag(surface, label, x, y + 5, Colour::WHITE, true);
    }
}

fn draw_hosted_title(
    surface: &mut Pix2D<'_>,
    core: &Client,
    assets: &TitleBoxAssets<'_>,
    label: &str,
) {
    let x = TITLE_BOX_W / 2;
    let welcome_y = (TITLE_BOX_H / 2) - 30;
    let button_y = (TITLE_BOX_H / 2) + 20;
    if let Some(b12) = assets.b12 {
        draw_hosted_status_lines(surface, core, b12, x, welcome_y);
    }
    if let Some(button) = assets.button {
        button.plot_sprite(surface, x - 73, button_y - 20);
    }
    if let Some(b12) = assets.b12 {
        b12.centre_string_tag(surface, "Log In", x, button_y - 1, Colour::WHITE, true);
        b12.centre_string_tag(surface, label, x, button_y + 14, Colour::YELLOW, true);
    }
}

fn draw_hosted_status_lines(
    surface: &mut Pix2D<'_>,
    core: &Client,
    b12: &PixFont,
    x: i32,
    welcome_y: i32,
) {
    // The embedding host owns the Java message lines here:
    // it writes them while its login waits (queue, retry,
    // transfer) and clears them otherwise.
    if core.login_mes1.is_empty() && core.login_mes2.is_empty() {
        b12.centre_string_tag(
            surface,
            "Welcome to RuneScape",
            x,
            welcome_y,
            Colour::YELLOW,
            true,
        );
    } else if core.login_mes1.is_empty() {
        b12.centre_string_tag(
            surface,
            &core.login_mes2,
            x,
            welcome_y,
            Colour::YELLOW,
            true,
        );
    } else {
        b12.centre_string_tag(
            surface,
            &core.login_mes1,
            x,
            welcome_y - 8,
            Colour::YELLOW,
            true,
        );
        b12.centre_string_tag(
            surface,
            &core.login_mes2,
            x,
            welcome_y + 7,
            Colour::YELLOW,
            true,
        );
    }
}

fn draw_welcome_title(surface: &mut Pix2D<'_>, core: &Client, assets: &TitleBoxAssets<'_>) {
    let extra_y = (TITLE_BOX_H / 2) + 80;
    let welcome_y = (TITLE_BOX_H / 2) - 20;
    if let (Some(od), Some(p11)) = (core.on_demand.as_ref(), assets.p11) {
        p11.centre_string_tag(
            surface,
            &od.message,
            TITLE_BOX_W / 2,
            extra_y,
            0x75a9a9,
            true,
        );
    }
    if let Some(b12) = assets.b12 {
        b12.centre_string_tag(
            surface,
            "Welcome to RuneScape",
            TITLE_BOX_W / 2,
            welcome_y,
            Colour::YELLOW,
            true,
        );
    }
    let button_y = (TITLE_BOX_H / 2) + 20;
    draw_title_button(
        surface,
        assets,
        "New User",
        (TITLE_BOX_W / 2) - 80,
        button_y,
    );
    draw_title_button(
        surface,
        assets,
        "Existing User",
        (TITLE_BOX_W / 2) + 80,
        button_y,
    );
}

fn draw_credentials_title(surface: &mut Pix2D<'_>, core: &Client, assets: &TitleBoxAssets<'_>) {
    let mut y = (TITLE_BOX_H / 2) - 40;
    if let Some(b12) = assets.b12 {
        if core.login_mes1.is_empty() {
            b12.centre_string_tag(
                surface,
                &core.login_mes2,
                TITLE_BOX_W / 2,
                y - 7,
                Colour::YELLOW,
                true,
            );
        } else {
            b12.centre_string_tag(
                surface,
                &core.login_mes1,
                TITLE_BOX_W / 2,
                y - 15,
                Colour::YELLOW,
                true,
            );
            b12.centre_string_tag(
                surface,
                &core.login_mes2,
                TITLE_BOX_W / 2,
                y,
                Colour::YELLOW,
                true,
            );
        }
        y += 30;
        draw_login_inputs(surface, core, b12, y);
    }

    let button_y = (TITLE_BOX_H / 2) + 50;
    draw_title_button(surface, assets, "Login", (TITLE_BOX_W / 2) - 80, button_y);
    draw_title_button(surface, assets, "Cancel", (TITLE_BOX_W / 2) + 80, button_y);
}

fn draw_login_inputs(surface: &mut Pix2D<'_>, core: &Client, b12: &PixFont, y: i32) {
    let blink = core.loop_cycle % 40 < 20;
    let user_cursor = if core.login_select == 0 && blink {
        "@yel@|"
    } else {
        ""
    };
    let user_line = format!("Username: {}{}", core.login_user, user_cursor);
    b12.draw_string_tag(
        surface,
        &user_line,
        TITLE_BOX_W / 2 - 90,
        y,
        Colour::WHITE,
        true,
    );

    let pass_cursor = if core.login_select == 1 && blink {
        "@yel@|"
    } else {
        ""
    };
    let pass_line = format!(
        "Password: {}{}",
        JString::get_repeated_character(&core.login_pass),
        pass_cursor
    );
    b12.draw_string_tag(
        surface,
        &pass_line,
        TITLE_BOX_W / 2 - 88,
        y + 15,
        Colour::WHITE,
        true,
    );
}

fn draw_create_account_title(surface: &mut Pix2D<'_>, assets: &TitleBoxAssets<'_>) {
    let x = TITLE_BOX_W / 2;
    if let Some(b12) = assets.b12 {
        b12.centre_string_tag(
            surface,
            "Create a free account",
            x,
            (TITLE_BOX_H / 2) - 60,
            Colour::YELLOW,
            true,
        );
        let lines = [
            "To create a new account you need to",
            "go back to the main RuneScape webpage",
            "and choose the red 'create account'",
            "button at the top right of that page.",
        ];
        let mut y = (TITLE_BOX_H / 2) - 35;
        for line in lines {
            b12.centre_string_tag(surface, line, x, y, Colour::WHITE, true);
            y += 15;
        }
    }
    draw_title_button(surface, assets, "Cancel", x, (TITLE_BOX_H / 2) + 50);
}
