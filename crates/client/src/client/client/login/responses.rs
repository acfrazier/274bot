use super::super::*;

pub(super) fn refuse(
    client: &mut Client,
    mut stream: ClientStream,
    response: i32,
    stage: LoginStage,
    reconnect: bool,
) -> Result<(), LoginError> {
    let (mes1, mes2) = response_messages(client, response);
    let _ = stream.set_deadline(None);
    client.stream = Some(stream);
    let mut error = LoginError::response(response, mes1, mes2);
    if response == -1 {
        error.transport = Some(LoginTransportError::closed(stage));
    }
    Err(client.fail_title_login(error, reconnect))
}

fn response_messages(client: &Client, response: i32) -> (String, String) {
    match response {
        3..=10 => account_response(response),
        11..=17 => connection_response(response),
        18 if client.revision.spec().has_extended_login_responses => (
            "Account locked as we suspect it has been stolen.".into(),
            "Press 'recover a locked account' on front page.".into(),
        ),
        20 => (
            "Invalid loginserver requested".into(),
            "Please try using a different world.".into(),
        ),
        22..=26 if client.revision.spec().has_extended_login_responses => {
            revision_377_response(response)
        }
        -1 => (
            "No response from server".into(),
            "Please try using a different world.".into(),
        ),
        _ => (
            "Unexpected server response".into(),
            "Please try using a different world.".into(),
        ),
    }
}

fn account_response(response: i32) -> (String, String) {
    match response {
        3 => (String::new(), "Invalid username or password.".into()),
        4 => (
            "Your account has been disabled.".into(),
            "Please check your message-centre for details.".into(),
        ),
        5 => (
            "Your account is already logged in.".into(),
            "Try again in 60 secs...".into(),
        ),
        6 => (
            "RuneScape has been updated!".into(),
            "Please reload this page.".into(),
        ),
        7 => (
            "This world is full.".into(),
            "Please use a different world.".into(),
        ),
        8 => ("Unable to connect.".into(), "Login server offline.".into()),
        9 => (
            "Login limit exceeded.".into(),
            "Too many connections from your address.".into(),
        ),
        10 => ("Unable to connect.".into(), "Bad session id.".into()),
        _ => unexpected_response(),
    }
}

fn connection_response(response: i32) -> (String, String) {
    match response {
        11 => (String::new(), "Please try again.".into()),
        12 => (
            "You need a members account to login to this world.".into(),
            "Please subscribe, or use a different world.".into(),
        ),
        13 => (
            "Could not complete login.".into(),
            "Please try using a different world.".into(),
        ),
        14 => (
            "The server is being updated.".into(),
            "Please wait 1 minute and try again.".into(),
        ),
        16 => (
            "Login attempts exceeded.".into(),
            "Please wait 1 minute and try again.".into(),
        ),
        17 => (
            "You are standing in a members-only area.".into(),
            "To play on this world move to a free area first".into(),
        ),
        _ => unexpected_response(),
    }
}

fn revision_377_response(response: i32) -> (String, String) {
    match response {
        22 => ("Malformed login packet.".into(), "Please try again.".into()),
        23 => (
            "No reply from loginserver.".into(),
            "Please try again.".into(),
        ),
        24 => (
            "Error loading your profile.".into(),
            "Please contact customer support.".into(),
        ),
        25 => (
            "Unexpected loginserver response.".into(),
            "Please try using a different world.".into(),
        ),
        26 => (
            "This computers address has been blocked".into(),
            "as it was used to break our rules".into(),
        ),
        _ => unexpected_response(),
    }
}

fn unexpected_response() -> (String, String) {
    (
        "Unexpected server response".into(),
        "Please try using a different world.".into(),
    )
}
