//! The lines that people paste: read whole, or refused with a reason they can act on.

use agora_setup::lines::{Invitation, Misread, Request};

/// Written by another program.
const INVITE: &str = "agora-invite:0fch74sbcc5wj4eh2d1t78w3k78qjywk5dhgpjwsecnw62vbgdhjjwvvjcwqp2svfe9gj4b12dxs6erbed5sp2x39dxq24eh26ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4tp2db16ngkar9nc4h2r8k4d5s6arvmdxs7j8ht49k6as33c9gkje1q6rtk8csj64r6csb4cdh62e9r6wv3ad1k68rk08hc49gp6rvfenq788ht49hpyvbgehjjtc925gh70sbjedqpw8ht48r30c9h68s36csm6gtkadhp6wvkge1s75gp2rk2cdhp8s35cnk6c8kxtnmhbgp7";
const REQUEST: &str = "agora-request:0fch6rvv748x24c1h68sk8d9p6ww3jrb2cdj6ashg64s36d1n6rvkgeb1c9hp8sb648p24s35e1qq6tbm48x24rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cv36dhk6rskccsp6cs2fq8csfy13g";

fn invitation() -> Invitation {
    Invitation {
        relay: "https://relais.example.org/agora".to_owned().try_into().unwrap(),
        organisation: "5a".repeat(48).try_into().unwrap(),
        directory: "fedcba9876543210fedcba9876543210".try_into().unwrap(),
        account: "compte-1".try_into().unwrap(),
        person: "00112233445566778899aabbccddeeff".try_into().unwrap(),
    }
}

fn request() -> Request {
    Request {
        log: "0123456789abcdef0123456789abcdef".try_into().unwrap(),
        deposit: "c3".repeat(48).try_into().unwrap(),
    }
}

#[test]
fn both_lines_are_written_as_the_page_says() {
    assert_eq!(invitation().write(), INVITE);
    assert_eq!(request().write(), REQUEST);
}

#[test]
fn a_line_is_read_as_people_paste_it() {
    let wrapped: String = INVITE
        .chars()
        .enumerate()
        .flat_map(|(i, c)| [(i % 40 == 7).then_some('\n'), Some(c)])
        .flatten()
        .collect();
    for pasted in [
        INVITE.to_owned(),
        wrapped,
        INVITE.to_uppercase(),
        format!("  {INVITE}\r\n"),
        format!("Bonjour, voici la ligne : « {INVITE} »."),
        format!("agora enroll '{INVITE}'"),
        format!("Colle la ligne agora-invite: ci-dessous.\n{INVITE}"),
        format!("{INVITE}\n{REQUEST}"),
        // What messengers slip in a long word, and the marks of direction.
        format!("{}\u{202b}{}\u{2069}{}", &INVITE[..20], &INVITE[20..80], &INVITE[80..]),
        format!("{}\u{200f}{}\u{61c}{}", &INVITE[..20], &INVITE[20..80], &INVITE[80..]),
        format!("{}\u{200b}{}\u{ad}{}", &INVITE[..9], &INVITE[9..80], &INVITE[80..]),
    ] {
        assert_eq!(Invitation::read(&pasted), Ok(invitation()), "{pasted}");
    }
    // Each size fills the last sign another way.
    for length in 1..=10 {
        let account = "a".repeat(length).try_into().unwrap();
        let other = Invitation { account, ..invitation() };
        assert_eq!(Invitation::read(&other.write()), Ok(other));
    }
}

/// The line is a fixed one: the check lets one wrong line in a million million pass.
#[test]
fn each_changed_sign_is_refused() {
    for line in [INVITE, REQUEST] {
        let from = line.find(':').unwrap() + 2;
        for place in from..line.len() {
            for sign in "0123456789abcdefghjkmnpqrstvwxyz".chars() {
                let mut changed = line.to_owned();
                changed.replace_range(place..=place, &sign.to_string());
                if changed != line {
                    let read = Invitation::read(&changed).map(|_| ());
                    let read =
                        if line == INVITE { read } else { Request::read(&changed).map(|_| ()) };
                    assert_eq!(read, Err(Misread::Damaged), "{changed}");
                }
            }
        }
    }
}

#[test]
fn a_line_cut_anywhere_or_with_more_is_refused() {
    let from = INVITE.find(':').unwrap() + 1;
    for end in from..INVITE.len() {
        assert_eq!(Invitation::read(&INVITE[..end]), Err(Misread::Damaged), "{end}");
    }
    assert_eq!(Invitation::read(&format!("{INVITE} merci")), Err(Misread::Damaged));
    // The reason is the one of the line, not of the words around it.
    for text in [
        format!("Colle la ligne agora-invite: ci-dessous.\n{INVITE} merci"),
        format!("{}\n(c'est la ligne agora-invite: complète)", &INVITE[..200]),
    ] {
        assert_eq!(Invitation::read(&text), Err(Misread::Damaged), "{text}");
    }
}

/// Someone else wrote in the same conversation.
#[test]
fn of_two_lines_that_differ_none_is_taken() {
    let other = Invitation { account: "compte-9".try_into().unwrap(), ..invitation() }.write();
    for text in [
        format!("{INVITE}\n{other}"),
        format!("{INVITE} merci\n{other}"),
        format!("{other}\n{INVITE} merci"),
        format!("{}\n{other}", &INVITE[..300]),
        format!("{INVITE}\n{other}\n{INVITE}"),
        // One that this version cannot read is a line all the same.
        format!("{}\n{other}", INVITE.replacen(":0", ":1", 1)),
    ] {
        assert_eq!(Invitation::read(&text), Err(Misread::Several), "{text}");
    }
    let mine = Request { log: "f".repeat(32).try_into().unwrap(), ..request() }.write();
    assert_eq!(Request::read(&format!("{REQUEST} ok\n{mine}")), Err(Misread::Several));
    // The same one twice, and the line of the other sort.
    let twice = format!("« {INVITE} »\n{}\n{REQUEST}", INVITE.to_uppercase());
    assert_eq!(Invitation::read(&twice), Ok(invitation()));
}

#[test]
fn the_wrong_line_is_named() {
    assert_eq!(Invitation::read(REQUEST), Err(Misread::Request));
    assert_eq!(Request::read(INVITE), Err(Misread::Invitation));
    assert_eq!(Invitation::read(""), Err(Misread::Absent));
    assert_eq!(Invitation::read("https://relais.example.org"), Err(Misread::Absent));
    let later = INVITE.replacen(":0", ":1", 1);
    assert_eq!(Invitation::read(&later), Err(Misread::Version));
    // The name is in the check: one line does not pass for the other under its name.
    let renamed = invitation().write().replacen("invite", "request", 1);
    assert_eq!(Request::read(&renamed), Err(Misread::Damaged));
    assert_eq!(
        Misread::Damaged.french(),
        "cette ligne est incomplète ou a été modifiée : copie-la de nouveau en entier"
    );
}
