use agora_contract::{
    ids::{MessageId, PersonId},
    message::{Content, Identity, Message, tidy},
};

/// Every character there is, after itself and between letters: what `tidy`
/// gives, every reader accepts.
#[test]
fn what_tidy_gives_is_accepted() {
    let id = "00000000000000000000000000000001";
    let author = Identity::Person(PersonId::try_from(id).unwrap());
    let mut message = Message {
        id: MessageId::try_from(id).unwrap(),
        text: String::new(),
        session: None,
        to: Vec::new(),
        reply_to: None,
        hops: 0,
        content: Content::Note,
    };
    let all: Vec<char> = ('\0'..=char::MAX).collect();
    for chunk in all.chunks(1000) {
        let raw: String = chunk.iter().flat_map(|c| [*c, *c, 'x', *c]).collect();
        message.text = format!("a{}", tidy(&raw));
        assert!(message.write(&author).is_ok(), "refused from {:?} on", chunk[0]);
    }
}
