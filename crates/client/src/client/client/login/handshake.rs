use super::super::*;
use super::{accept, connection, responses};
use crate::client::outbound_377;

pub(super) fn login(
    client: &mut Client,
    username: &str,
    password: &str,
    reconnect: bool,
) -> Result<(), LoginError> {
    connection::prepare(client, username, password, reconnect);
    let mut stream = connection::open(client, reconnect)?;
    let mut stage = send_hello(client, &mut stream, username, reconnect)?;
    let mut response = read_response(client, &mut stream, stage, reconnect)?;
    if response == 0 {
        stage = send_login(client, &mut stream, username, password, reconnect)?;
        response = read_response(client, &mut stream, stage, reconnect)?;
    }
    if response == 1 && !client.external_reconnect_owner() {
        thread::sleep(Duration::from_secs(2));
        return login(client, username, password, reconnect);
    }
    if response == 21 {
        let remaining = remaining_delay(client, &mut stream, reconnect)?;
        return transfer_delay(client, stream, remaining, username, password, reconnect);
    }
    if response == 2 {
        return accept::cold_login(client, stream, reconnect);
    }
    if response == 15 {
        return accept::reconnect_login(client, stream, reconnect);
    }
    responses::refuse(client, stream, response, stage, reconnect)
}

fn send_hello(
    client: &mut Client,
    stream: &mut ClientStream,
    username: &str,
    reconnect: bool,
) -> Result<LoginStage, LoginError> {
    let userhash = JString::to_userhash(username);
    let login_server = ((userhash >> 16) & 0x1f) as i32;
    client.out.pos = 0;
    client.out.p1(14);
    client.out.p1(login_server);
    stream.write(client.out.data(), 2).map_err(|error| {
        client.fail_title_login(io_error(LoginStage::SendHello, &error), reconnect)
    })?;
    for _ in 0..8 {
        stream.read().map_err(|error| {
            client.fail_title_login(io_error(LoginStage::ReadHello, &error), reconnect)
        })?;
    }
    Ok(LoginStage::ReadHello)
}

fn send_login(
    client: &mut Client,
    stream: &mut ClientStream,
    username: &str,
    password: &str,
    reconnect: bool,
) -> Result<LoginStage, LoginError> {
    let seed = read_seed(client, stream, reconnect)?;
    client.write_login_block(seed, username, password);
    encrypt_login_block(client);
    let loginout = write_login_wrapper(client, seed, reconnect);
    set_login_random(client, seed);
    stream
        .write(loginout.data(), loginout.pos)
        .map_err(|error| {
            client.fail_title_login(io_error(LoginStage::SendLogin, &error), reconnect)
        })?;
    Ok(LoginStage::ReadResponse)
}

fn read_seed(
    client: &mut Client,
    stream: &mut ClientStream,
    reconnect: bool,
) -> Result<[i32; 4], LoginError> {
    client.r#in.clear_frame_end();
    stream
        .read_bytes(client.r#in.data_mut(), 0, 8)
        .map_err(|error| {
            client.fail_title_login(io_error(LoginStage::ReadSeed, &error), reconnect)
        })?;
    client.r#in.pos = 0;
    let login_seed = client.r#in.g8();
    Ok([
        login_random(),
        login_random(),
        (login_seed >> 32) as i32,
        (login_seed & 0xffff_ffff) as i32,
    ])
}

fn encrypt_login_block(client: &mut Client) {
    if let Some(profile) = &client.session_profile {
        let (n, e) = profile.rsa_biguints();
        client.out.rsaenc(n, e);
    } else {
        let (n, e) = login_rsa::active_biguints();
        client.out.rsaenc(&n, &e);
    }
}

fn write_login_wrapper(client: &mut Client, seed: [i32; 4], reconnect: bool) -> Packet {
    let mut loginout = Packet::alloc(1);
    if client.revision.is_377() {
        outbound_377::write_login_wrapper(
            &mut loginout,
            outbound_377::LoginWrapperMode {
                reconnect,
                low_mem: client.config.lowmem,
            },
            &client.jag_checksum,
            &client.out,
        );
    } else {
        write_legacy_login_wrapper(client, &mut loginout, reconnect);
    }
    client.out.random = Some(Isaac::new(&seed));
    loginout
}

fn write_legacy_login_wrapper(client: &Client, loginout: &mut Packet, reconnect: bool) {
    loginout.p1(if reconnect { 18 } else { 16 });
    loginout.p1((client.out.pos + 36 + 1 + 1 + 2) as i32);
    loginout.p1(255);
    loginout.p2(client.revision.as_i32());
    loginout.p1(if client.config.lowmem { 1 } else { 0 });
    for checksum in &client.jag_checksum[..9] {
        loginout.p4(*checksum);
    }
    loginout.pdata(client.out.data(), 0, client.out.pos);
}

fn set_login_random(client: &mut Client, mut seed: [i32; 4]) {
    for value in seed.iter_mut() {
        *value = value.wrapping_add(50);
    }
    client.random_in = Some(Isaac::new(&seed));
}

fn read_response(
    client: &mut Client,
    stream: &mut ClientStream,
    stage: LoginStage,
    reconnect: bool,
) -> Result<i32, LoginError> {
    stream
        .read()
        .map_err(|error| client.fail_title_login(io_error(stage, &error), reconnect))
}

fn remaining_delay(
    client: &mut Client,
    stream: &mut ClientStream,
    reconnect: bool,
) -> Result<i32, LoginError> {
    stream.read().map_err(|error| {
        client.fail_title_login(io_error(LoginStage::ReadTransferDelay, &error), reconnect)
    })
}

fn transfer_delay(
    client: &mut Client,
    stream: ClientStream,
    remaining: i32,
    username: &str,
    password: &str,
    reconnect: bool,
) -> Result<(), LoginError> {
    if remaining < 0 {
        return Err(client.fail_title_login(
            transport_error(LoginTransportError::closed(LoginStage::ReadTransferDelay)),
            reconnect,
        ));
    }
    let transfer_error = LoginError {
        code: 21,
        mes1: "You have only just left another world".into(),
        mes2: format!("Your profile will be transferred in: {remaining} seconds"),
        retry_after: Some(Duration::from_secs(remaining as u64)),
        transport: None,
    };
    if client.external_reconnect_owner() {
        drop(stream);
        return Err(client.fail_title_login(transfer_error, reconnect));
    }
    for seconds in (0..=remaining).rev() {
        client.login_mes1 = "You have only just left another world".into();
        client.login_mes2 = format!("Your profile will be transferred in: {seconds} seconds");
        thread::sleep(Duration::from_secs(1));
    }
    drop(stream);
    login(client, username, password, reconnect)
}
