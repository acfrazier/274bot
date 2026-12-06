use client::io::{ClientProt, Packet};

use super::errors::{AbuseReason, Base37Name, PacketError};
use super::send::{integer, Send};

impl Send {
    /// Drag an inventory row. The final byte is the client's insertion mode.
    pub fn inv_buttond(
        com: i32,
        slot: i32,
        target_slot: i32,
        insert: bool,
    ) -> Result<Self, PacketError> {
        integer("com", com, 0, 65535)?;
        integer("slot", slot, 0, 65535)?;
        integer("target_slot", target_slot, 0, 65535)?;
        let mut body = [0; 67];
        body[..2].copy_from_slice(&(com as u16).to_be_bytes());
        body[2..4].copy_from_slice(&(slot as u16).to_be_bytes());
        body[4..6].copy_from_slice(&(target_slot as u16).to_be_bytes());
        body[6] = u8::from(insert);
        Ok(Self::inline(ClientProt::INV_BUTTOND, body, 7))
    }

    /// Report a tutorial tab click, using the handler's 0 through 13 domain.
    pub fn tut_clickside(tab: i32) -> Result<Self, PacketError> {
        integer("tab", tab, 0, 13)?;
        let mut body = [0; 67];
        body[0] = tab as u8;
        Ok(Self::inline(ClientProt::TUT_CLICKSIDE, body, 1))
    }

    /// Save a design. Identity-kit ownership/type checks remain engine content checks.
    /// An absent kit uses the decoder's 255 sentinel. `Some(255)` is invalid.
    pub fn idk_savedesign(
        gender: i32,
        kits: [Option<u8>; 7],
        colours: [i32; 5],
    ) -> Result<Self, PacketError> {
        integer("gender", gender, 0, 1)?;
        for kit in kits.into_iter().flatten() {
            integer("kit", i32::from(kit), 0, 254)?;
        }
        for (colour, max) in colours.into_iter().zip([11, 15, 15, 5, 7]) {
            integer("colour", colour, 0, max)?;
        }
        let mut body = [0; 67];
        body[0] = gender as u8;
        for (index, kit) in kits.into_iter().enumerate() {
            body[1 + index] = kit.unwrap_or(255);
        }
        for (index, colour) in colours.into_iter().enumerate() {
            body[8 + index] = colour as u8;
        }
        Ok(Self::inline(ClientProt::IDK_SAVEDESIGN, body, 13))
    }

    /// Set chat modes using the real client's public/private/trade domains.
    pub fn chat_setmode(public: i32, private: i32, trade: i32) -> Result<Self, PacketError> {
        integer("public", public, 0, 3)?;
        integer("private", private, 0, 2)?;
        integer("trade", trade, 0, 2)?;
        let mut body = [0; 67];
        body[..3].copy_from_slice(&[public as u8, private as u8, trade as u8]);
        Ok(Self::inline(ClientProt::CHAT_SETMODE, body, 3))
    }

    fn name(named: ClientProt, name: Base37Name) -> Self {
        let mut body = [0; 67];
        body[..8].copy_from_slice(&name.value().to_be_bytes());
        Self::inline(named, body, 8)
    }

    /// Add a validated account to the friend list.
    pub fn friendlist_add(name: Base37Name) -> Self {
        Self::name(ClientProt::FRIENDLIST_ADD, name)
    }
    /// Remove a validated account from the friend list.
    pub fn friendlist_del(name: Base37Name) -> Self {
        Self::name(ClientProt::FRIENDLIST_DEL, name)
    }
    /// Add a validated account to the ignore list.
    pub fn ignorelist_add(name: Base37Name) -> Self {
        Self::name(ClientProt::IGNORELIST_ADD, name)
    }
    /// Remove a validated account from the ignore list.
    pub fn ignorelist_del(name: Base37Name) -> Self {
        Self::name(ClientProt::IGNORELIST_DEL, name)
    }

    /// Report a validated account with one of the twelve legal reasons.
    pub fn report_abuse(name: Base37Name, reason: AbuseReason, moderator_mute: bool) -> Self {
        let mut body = [0; 67];
        body[..8].copy_from_slice(&name.value().to_be_bytes());
        body[8] = reason.value();
        body[9] = u8::from(moderator_mute);
        Self::inline(ClientProt::REPORT_ABUSE, body, 10)
    }

    /// Pack a private message with the real client codec and a validated recipient.
    pub fn message_private(name: Base37Name, text: &str) -> Result<Self, PacketError> {
        Self::chat(
            ClientProt::MESSAGE_PRIVATE,
            &name.value().to_be_bytes(),
            text,
        )
    }

    /// Pack a public message with validated colour (0..11) and effect (0..5).
    pub fn message_public(colour: i32, effect: i32, text: &str) -> Result<Self, PacketError> {
        integer("colour", colour, 0, 11)?;
        integer("effect", effect, 0, 5)?;
        Self::chat(
            ClientProt::MESSAGE_PUBLIC,
            &[colour as u8, effect as u8],
            text,
        )
    }

    fn chat(named: ClientProt, prefix: &[u8], text: &str) -> Result<Self, PacketError> {
        const ALPHABET: &str = " etaoihnsrdlumwcyfgpbvkxjqz0123456789!?.,:;()-&*\\'@#+=£$%\"[]";
        let mut count = 0;
        for character in text.chars() {
            count += 1;
            if count > 80 || !ALPHABET.contains(character.to_ascii_lowercase()) {
                return Err(PacketError::InvalidText);
            }
        }
        let mut packed = Packet::new(vec![0; prefix.len() + count]);
        packed.pdata(prefix, 0, prefix.len());
        client::wordfilter::WordPack::pack(&mut packed, text);
        let packed_length = packed.pos - prefix.len();
        if packed_length > 100 {
            return Err(PacketError::BodyTooLong {
                length: packed_length,
                max: 100,
            });
        }
        Self::variable(named, packed.data()[..packed.pos].to_vec())
    }

    /// Resolve and format a command through the selected debug catalog.
    /// Profile/session admission is still mandatory at the dispatch boundary.
    pub fn client_cheat(
        catalog: &crate::debug_commands::DebugCatalog,
        command: &str,
    ) -> Result<Self, PacketError> {
        validate_cheat_command(command)?;
        let entry = resolve_cheat_entry(catalog, command)?;
        let values: Vec<String> = cheat_values(command);
        let formatted = entry
            .format_command(&values)
            .map_err(PacketError::InvalidCheat)?;
        if formatted != command {
            return Err(PacketError::InvalidCheat("noncanonical command".into()));
        }
        let mut packet = Self::variable(ClientProt::CLIENT_CHEAT, cheat_body(command))?;
        packet.catalog_revision = Some(catalog.revision());
        Ok(packet)
    }
}

fn validate_cheat_command(command: &str) -> Result<(), PacketError> {
    if !command.is_ascii() || command.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(PacketError::InvalidCheat(
            "command must be printable ASCII".into(),
        ));
    }
    if command.len() > 80 {
        return Err(PacketError::BodyTooLong {
            length: command.len() + 1,
            max: 81,
        });
    }
    Ok(())
}

fn resolve_cheat_entry<'a>(
    catalog: &'a crate::debug_commands::DebugCatalog,
    command: &str,
) -> Result<&'a crate::debug_commands::DebugCommand, PacketError> {
    let mut tokens = command.split(' ');
    let name = tokens.next().unwrap_or_default();
    catalog
        .commands()
        .iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| PacketError::InvalidCheat("unknown command".into()))
}

fn cheat_values(command: &str) -> Vec<String> {
    command.split(' ').skip(1).map(str::to_owned).collect()
}

fn cheat_body(command: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(command.len() + 1);
    body.extend_from_slice(command.as_bytes());
    body.push(10);
    body
}
