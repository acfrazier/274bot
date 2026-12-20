use super::super::*;

pub(super) fn prepare(client: &mut Client, username: &str, password: &str, reconnect: bool) {
    client.pending_local_idle_request = false;
    client.login_user = username.to_string();
    client.login_pass = password.to_string();
    client.last_login_reconnect = Some(reconnect);
    if !reconnect {
        client.login_mes1.clear();
        client.login_mes2 = "Connecting to server...".into();
    }
}

pub(super) fn open(client: &mut Client, reconnect: bool) -> Result<ClientStream, LoginError> {
    let reuse = client.baton;
    client.baton = false;
    let (transport, host, port) = client.session_game_endpoint();
    let deadline = client.login_deadline.take();
    let cancel = client.login_cancel.take();
    let adopted = if reuse { client.stream.take() } else { None };
    let opened = match adopted {
        Some(stream) => open_adopted(stream, deadline, cancel.as_ref()),
        None => connect(transport, &host, port, deadline, cancel.as_ref()),
    };
    opened
        .map_err(|error| client.fail_title_login(io_error(LoginStage::Connect, &error), reconnect))
}

fn open_adopted(
    mut stream: ClientStream,
    deadline: Option<Instant>,
    cancel: Option<&LoginCancel>,
) -> io::Result<ClientStream> {
    stream.set_deadline(deadline)?;
    if let Some(cancel) = cancel {
        stream.attach_cancel(cancel)?;
    }
    Ok(stream)
}

fn connect(
    transport: crate::Transport,
    host: &str,
    port: u16,
    deadline: Option<Instant>,
    cancel: Option<&LoginCancel>,
) -> io::Result<ClientStream> {
    match deadline {
        Some(deadline) => ClientStream::connect_until(transport, host, port, deadline, cancel),
        None => connect_without_deadline(transport, host, port, cancel),
    }
}

fn connect_without_deadline(
    transport: crate::Transport,
    host: &str,
    port: u16,
    cancel: Option<&LoginCancel>,
) -> io::Result<ClientStream> {
    let mut stream = ClientStream::connect_for(transport, host, port)?;
    if let Some(cancel) = cancel {
        stream.attach_cancel(cancel)?;
    }
    Ok(stream)
}
