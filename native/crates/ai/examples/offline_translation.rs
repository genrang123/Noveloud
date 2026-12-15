mod support;
use reader_ai::{
    ChapterResult, ChatClient, ChatConfig, Consent, Endpoint, Journal, Passage, Translation, Unit,
};
use serde_json::json;

fn main() -> reader_ai::Result<()> {
    let fake = support::Fake::start(|_| {
        support::completion(json!({"translations":[{"id":1,"text_vi":"Bonjour."}]}))
    });
    let folder = support::scratch();
    let path = folder.path().join("journal.sqlite3");
    let endpoint = Endpoint::parse(&fake.url)?;
    let consent = Consent::confirmed(endpoint.clone(), "sample", "fr")?;
    let client = ChatClient::new(ChatConfig::new(endpoint, "offline-demo"), None)?;
    let unit = Unit {
        book: "sample",
        language: "fr",
        run: "production-1",
        chapter: 1,
        name: "translate",
    };
    let passages = [Passage {
        text: "Hello.".into(),
        metadata: json!({"type":"dialogue","speaker_id":"c1"}),
        edited: None,
    }];
    let task = Translation {
        unit,
        source_language: "en",
        passages: &passages,
        context: &json!({"glossary":[]}),
    };
    for _ in 0..2 {
        let chapter = task.run(
            &Journal::open(&path)?,
            Some((&client, &consent)),
            None,
            || false,
        )?;
        assert_eq!(chapter, ChapterResult::Complete(vec!["Bonjour.".into()]));
    }
    assert_eq!(fake.received.lock().unwrap().len(), 1);
    println!("Bonjour. Two runs, one loopback request.");
    Ok(())
}
