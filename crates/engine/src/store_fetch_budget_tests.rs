// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Mail downloaded whole in the background counts against the memory budget as content brought
//! in from disk does (#2616): once saved, what is past the budget goes back to naming it on disk,
//! however much the server has to give.

use mailcraft_model::sync::{
    EwsFolderDeltas, EwsMailResult, EwsMessagePage, GraphFetchResult, GraphFetched, GraphFolder, GraphMessage, ServerMessage,
};
use mailcraft_model::{Address, FolderKind};

use super::*;
use crate::cmd::ews_mail::{apply_ews_fetch, apply_ews_mail, ews_fetch_request};

const ME: &str = "ada@example.org";
const URL: &str = "https://exchange.example.org/EWS/Exchange.asmx";

/// The bytes of bodies, attachments and originals the mailbox holds in memory.
fn held(s: &Session) -> u64 {
    s.mailbox
        .messages
        .values()
        .map(|m| {
            let body = m.body.text.len() + m.body.html.as_ref().map_or(0, String::len) + m.hidden_text.len();
            let files: usize = m.attachments.iter().map(|a| a.data.len()).sum();
            (body + files + m.original.as_ref().map_or(0, |o| o.data.len())) as u64
        })
        .sum()
}

/// Message `n` as the server sends it whole: a long text and a file, each about `len` bytes.
fn mime(n: usize, len: usize) -> Vec<u8> {
    let line = format!("Line of message {n:04}, written out to be long enough to keep on disk.\r\n");
    let block = line.repeat(len / line.len() + 1);
    format!(
        "From: Zoe Park <zoe@example.org>\r\nTo: Ada <{ME}>\r\nSubject: Report {n}\r\nMessage-ID: <M{n}@example.org>\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{block}\
         --b\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=\"notes-{n}.txt\"\r\n\r\n{block}\
         --b--\r\n"
    )
    .into_bytes()
}

#[test]
fn a_long_background_download_keeps_about_the_budget_in_memory() {
    let tmp = Temp::new("fetch-budget");
    let path = tmp.file();
    let mut s = Session::empty();
    let account = s.run("account.add", &json!({"email": ME, "kind": "exchange", "ews": {"url": URL}})).unwrap()["id"].as_u64().unwrap();
    s.run("account.edit", &json!({"id": account, "keepOffline": "all"})).unwrap();
    let piece = || EwsMailResult { account, email: ME.into(), url: URL.into(), partial: true, ..Default::default() };
    let inbox = GraphFolder { id: "F1".into(), name: "Inbox".into(), kind: FolderKind::Inbox, ..Default::default() };
    apply_ews_mail(
        &mut s,
        EwsMailResult {
            folders: Some(EwsFolderDeltas { changed: vec![inbox], afresh: true, ..Default::default() }),
            hierarchy: "H".into(),
            ..piece()
        },
    )
    .unwrap();
    // Far more on the server than the budget: 60 messages of about 64 KB, against 256 KB.
    const MESSAGES: usize = 60;
    const LEN: usize = 32 << 10;
    let listed: Vec<GraphMessage> = (0..MESSAGES)
        .map(|n| GraphMessage {
            server: ServerMessage { id: format!("A{n}"), size: 2 * LEN as u64, change_key: "CK1".into(), ..Default::default() },
            message_id: format!("M{n}@example.org"),
            subject: format!("Report {n}"),
            from: Address::new("Zoe Park", "zoe@example.org"),
            to: vec![Address::new("Ada", ME)],
            received: 1_000 + n as i64,
            ..Default::default()
        })
        .collect();
    let page = EwsMessagePage { folder: "F1".into(), messages: listed, afresh: true, last: true, state: "S-1".into(), ..Default::default() };
    apply_ews_mail(&mut s, EwsMailResult { pages: vec![page], ..piece() }).unwrap();
    s.path = Some(path.clone());
    save(&path, &s.mailbox).unwrap();
    s.loaded_budget = 256 << 10;
    const BATCH: usize = 5;
    let batch_bytes = (BATCH * 2 * LEN) as u64 * 2;
    let mut fetched = 0;
    let mut most = 0;
    while fetched < MESSAGES {
        let asked = ews_fetch_request(&s, account, None, BATCH).unwrap();
        assert!(!asked.ids.is_empty(), "{fetched} fetched");
        let mime_of = |id: &str| mime(id.trim_start_matches('A').parse().unwrap(), LEN);
        let result = GraphFetchResult {
            account,
            email: ME.into(),
            fetched: asked.ids.iter().map(|id| GraphFetched { id: id.clone(), mime: mime_of(id) }).collect(),
            ..Default::default()
        };
        assert_eq!(apply_ews_fetch(&mut s, result).unwrap()["fetched"], asked.ids.len());
        fetched += asked.ids.len();
        most = most.max(held(&s));
        // The autosave writes the batch, as the window's does between batches.
        save(&path, &s.mailbox).unwrap();
        s.dirty = false;
    }
    // Everything came, and nothing was lost: each message reads whole, from memory or from disk.
    for n in 0..MESSAGES {
        let id = s.mailbox.messages.values().find(|m| m.subject == format!("Report {n}")).unwrap().id;
        assert!(!s.mailbox.message(id).unwrap().unfetched);
        s.load_message(id).unwrap();
        assert!(s.mailbox.message(id).unwrap().body.text.starts_with(&format!("Line of message {n:04}")));
    }
    // In memory at any time: the budget and the batch just taken, not all the server had.
    let offered = (MESSAGES * 2 * LEN) as u64;
    assert!(most <= s.loaded_budget + batch_bytes, "held {most} of {offered}");
    assert!(s.resident_bytes() <= s.loaded_budget + batch_bytes, "{}", s.resident_bytes());
}
