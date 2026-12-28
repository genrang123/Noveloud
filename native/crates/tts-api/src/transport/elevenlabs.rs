//! ElevenLabs REST transport (`GET /v1/models`, paginated `GET /v2/voices`,
//! read-only public `GET /v1/shared-voices` discovery, `POST /v1/text-to-speech/{voice_id}`).

use super::{
    discovery::{
        DEFAULT_PUBLIC_PAGE_SIZE, ElevenLabsPublicQuery, MAX_CONSECUTIVE_EMPTY_PAGES,
        MAX_DISCOVERY_JSON_BYTES, MAX_FILTER_TOKEN_BYTES, MAX_PAGE_SIZE, MAX_PUBLIC_PAGE_INDEX,
        MAX_PUBLIC_PAGES_PER_CALL, MAX_PUBLIC_VOICES_PER_CALL, PublicVoice, PublicVoiceAccess,
        PublicVoicePage,
        sanitize::{
            check_cancel, clean_text, normalize_gender, parse_page_token, push_bounded_lang,
            sanitize_preview, validate_filter_token, validate_lang_filter, validate_search_query,
        },
    },
    http::{
        AuthKind, MAX_JSON_BYTES, MAX_PAGES, PROBE_TIMEOUT, SYNTH_TIMEOUT, Session, primary_lang,
        push_unique, push_unique_lang, read_binary_audio, read_json, sanitize_preview_url,
        valid_id,
    },
};
use crate::{Access, Audio, Catalog, Failure, Provider, Speech, Voice};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::atomic::AtomicBool};

pub(super) fn probe(access: &Access<'_>) -> Result<Catalog, Failure> {
    let session = Session::new(access, AuthKind::XiApiKey, PROBE_TIMEOUT)?;
    let models = fetch_models(&session)?;
    let voices = fetch_voices(&session)?;
    Ok(Catalog {
        models,
        voices,
        verified: true,
    })
}

pub(super) fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    let voice = speech.voice.trim();
    if !valid_id(voice) {
        return Err(Failure::MissingVoice);
    }
    let model = access.model.trim();
    if !valid_id(model) {
        return Err(Failure::MissingModel);
    }
    if speech.text.trim().is_empty() {
        return Err(Failure::Unsupported);
    }
    let session = Session::new(access, AuthKind::XiApiKey, SYNTH_TIMEOUT)?;
    let url = session.url(
        &["v1", "text-to-speech", voice],
        &[("output_format", "mp3_44100_128")],
    )?;
    let mut body = json!({
        "text": speech.text,
        "model_id": model,
    });
    // Only models that explicitly accept ISO 639-1 `language_code` receive it.
    // Never send `speed` or `style` (disallowed on v4 and handled post-hoc by FFmpeg).
    if supports_language_code(model)
        && let Some(lang) = primary_lang(speech.language)
        && lang.len() == 2
    {
        body["language_code"] = Value::String(lang);
    }
    let resp = session.post_json(url, "audio/mpeg, audio/*;q=0.9", &body, Some(cancel))?;
    read_binary_audio(resp, cancel, Failure::MissingVoice, 24_000)
}

fn supports_language_code(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("turbo_v2_5") || lower.contains("flash_v2_5") || lower == "eleven_v3"
}

fn fetch_models(session: &Session) -> Result<Vec<String>, Failure> {
    let url = session.url(&["v1", "models"], &[])?;
    let resp = session.get(url, "application/json", None)?;
    let value = read_json(
        resp,
        MAX_JSON_BYTES,
        None,
        Failure::Unsupported,
        Failure::Uncertain,
    )?;
    let items = value
        .as_array()
        .or_else(|| value.get("models").and_then(Value::as_array))
        .ok_or(Failure::Uncertain)?;
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if item.get("can_do_text_to_speech").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let id = item
            .get("model_id")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if valid_id(id) {
            push_unique(&mut models, &mut seen, id);
        }
    }
    Ok(models)
}

fn fetch_voices(session: &Session) -> Result<Vec<Voice>, Failure> {
    let mut voices = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_tokens = HashSet::new();
    let mut next_token: Option<String> = None;
    let mut page = 0usize;

    loop {
        page += 1;
        if page > MAX_PAGES {
            return Err(Failure::Uncertain);
        }
        let mut query = vec![("page_size", "100")];
        if let Some(ref token) = next_token {
            query.push(("next_page_token", token.as_str()));
        }
        let url = session.url(&["v2", "voices"], &query)?;
        let resp = session.get(url, "application/json", None)?;
        let value = read_json(
            resp,
            MAX_JSON_BYTES,
            None,
            Failure::Unsupported,
            Failure::Uncertain,
        )?;
        let items = value
            .get("voices")
            .and_then(Value::as_array)
            .ok_or(Failure::Uncertain)?;
        let mut added = 0usize;
        for item in items {
            if let Some(voice) = parse_voice(item)
                && seen_ids.insert(voice.id.clone())
            {
                voices.push(voice);
                added += 1;
            }
        }
        let has_more = value.get("has_more").and_then(Value::as_bool);
        let token = value
            .get("next_page_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        if has_more == Some(true) && token.is_none() {
            return Err(Failure::Uncertain);
        }
        if has_more == Some(false) || token.is_none() {
            break;
        }
        let token = token.unwrap();
        if !seen_tokens.insert(token.clone()) {
            return Err(Failure::Uncertain);
        }
        if page > 1 && !items.is_empty() && added == 0 {
            return Err(Failure::Uncertain);
        }
        next_token = Some(token);
    }

    Ok(voices)
}

fn parse_voice(item: &Value) -> Option<Voice> {
    let id = item
        .get("voice_id")
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)?
        .trim();
    if !valid_id(id) {
        return None;
    }
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned();

    let mut languages = Vec::new();
    let mut seen_langs = HashSet::new();
    if let Some(verified) = item.get("verified_languages").and_then(Value::as_array) {
        for entry in verified {
            if let Some(loc) = entry
                .get("locale")
                .or_else(|| entry.get("language"))
                .and_then(Value::as_str)
            {
                push_unique_lang(&mut languages, &mut seen_langs, loc);
            }
        }
    }
    let labels = item.get("labels");
    if let Some(lang) = labels
        .and_then(|l| l.get("language"))
        .and_then(Value::as_str)
    {
        push_unique_lang(&mut languages, &mut seen_langs, lang);
    }
    if let Some(lang) = item
        .pointer("/fine_tuning/language")
        .and_then(Value::as_str)
    {
        push_unique_lang(&mut languages, &mut seen_langs, lang);
    }

    let gender = label_str(labels, "gender");
    let age = label_str(labels, "age");
    let tone = first_label(labels, &["description", "descriptive", "use_case"]);
    let preview_url = sanitize_preview_url(item.get("preview_url").and_then(Value::as_str));

    Some(Voice {
        id: id.to_owned(),
        name,
        languages,
        gender,
        age,
        tone,
        preview_url,
    })
}

fn label_str(labels: Option<&Value>, key: &str) -> String {
    labels
        .and_then(|l| l.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

fn first_label(labels: Option<&Value>, keys: &[&str]) -> String {
    for key in keys {
        let val = label_str(labels, key);
        if !val.is_empty() {
            return val;
        }
    }
    String::new()
}

/// Explicit read-only search of the ElevenLabs public Voice Library (`GET /v1/shared-voices`).
/// Never mutates the account and never emits grantable `Catalog` entries.
pub(super) fn discover_public_voices(
    access: &Access<'_>,
    query: &ElevenLabsPublicQuery,
    cancel: Option<&AtomicBool>,
) -> Result<PublicVoicePage, Failure> {
    check_cancel(cancel)?;
    if access.provider != Provider::ElevenLabs {
        return Err(Failure::Unsupported);
    }
    if query.page > MAX_PUBLIC_PAGE_INDEX {
        return Err(Failure::Unsupported);
    }
    let page_size = if query.page_size == 0 {
        DEFAULT_PUBLIC_PAGE_SIZE
    } else if query.page_size <= MAX_PAGE_SIZE {
        query.page_size
    } else {
        return Err(Failure::Unsupported);
    };
    let max_pages = if query.max_pages == 0 {
        1
    } else if query.max_pages <= MAX_PUBLIC_PAGES_PER_CALL {
        query.max_pages
    } else {
        return Err(Failure::Unsupported);
    };
    let max_voices = if query.max_voices == 0 {
        MAX_PUBLIC_VOICES_PER_CALL
    } else if query.max_voices <= MAX_PUBLIC_VOICES_PER_CALL {
        query.max_voices
    } else {
        return Err(Failure::Unsupported);
    };

    let search = validate_search_query(query.search.as_deref())?;
    let language = validate_lang_filter(query.language.as_deref())?;
    let locale = validate_lang_filter(query.locale.as_deref())?;
    let gender = validate_filter_token(query.gender.as_deref())?;
    let age = validate_filter_token(query.age.as_deref())?;
    let accent = validate_filter_token(query.accent.as_deref())?;
    let category = validate_filter_token(query.category.as_deref())?;
    let use_case = validate_filter_token(query.use_case.as_deref())?;
    let sort = validate_filter_token(query.sort.as_deref())?;

    let session = Session::new(access, AuthKind::XiApiKey, PROBE_TIMEOUT)?;
    let page_size_s = page_size.to_string();

    let mut voices = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_sort_ids = HashSet::new();
    let mut current_page = query.page;
    let mut pages_fetched = 0usize;
    let mut consecutive_empty = 0usize;
    let mut total_count = None;

    let (has_more, truncated, next_page) = loop {
        check_cancel(cancel)?;
        pages_fetched += 1;
        let page_s = current_page.to_string();
        let mut params = vec![
            ("page_size", page_size_s.as_str()),
            ("page", page_s.as_str()),
        ];
        if let Some(ref s) = search {
            params.push(("search", s.as_str()));
        }
        if let Some(ref l) = language {
            params.push(("language", l.as_str()));
        }
        if let Some(ref loc) = locale {
            params.push(("locale", loc.as_str()));
        }
        if let Some(ref g) = gender {
            params.push(("gender", g.as_str()));
        }
        if let Some(ref a) = age {
            params.push(("age", a.as_str()));
        }
        if let Some(ref ac) = accent {
            params.push(("accent", ac.as_str()));
        }
        if let Some(ref c) = category {
            params.push(("category", c.as_str()));
        }
        if let Some(ref u) = use_case {
            params.push(("use_cases", u.as_str()));
        }
        if let Some(featured) = query.featured {
            params.push(("featured", if featured { "true" } else { "false" }));
        }
        if let Some(ref s) = sort {
            params.push(("sort", s.as_str()));
        }

        let url = session.url(&["v1", "shared-voices"], &params)?;
        let resp = session.get(url, "application/json", cancel)?;
        let value = read_json(
            resp,
            MAX_DISCOVERY_JSON_BYTES,
            cancel,
            Failure::Unsupported,
            Failure::Uncertain,
        )?;
        if !value.is_object() {
            return Err(Failure::Uncertain);
        }
        let items = value
            .get("voices")
            .and_then(Value::as_array)
            .ok_or(Failure::Uncertain)?;
        if let Some(count) = value.get("total_count").and_then(Value::as_u64) {
            total_count = Some(count);
        }
        let has_more_flag = match value.get("has_more") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(Failure::Uncertain),
        };
        let sort_cursor = parse_page_token(
            value
                .get("last_sort_id")
                .or_else(|| value.get("next_page_token")),
        )?;

        let mut added = 0usize;
        let mut hit_voice_cap = false;
        for item in items {
            if let Some(entry) = parse_shared_voice(item) {
                if seen_ids.contains(&entry.voice.id) {
                    continue;
                }
                if voices.len() >= max_voices {
                    hit_voice_cap = true;
                    break;
                }
                seen_ids.insert(entry.voice.id.clone());
                voices.push(entry);
                added += 1;
            }
        }

        if hit_voice_cap {
            break (true, true, None);
        }

        if !has_more_flag {
            break (false, false, None);
        }

        if let Some(cursor) = sort_cursor
            && !seen_sort_ids.insert(cursor)
        {
            return Err(Failure::Uncertain);
        }

        if items.is_empty() {
            consecutive_empty += 1;
            if consecutive_empty > MAX_CONSECUTIVE_EMPTY_PAGES {
                return Err(Failure::Uncertain);
            }
        } else {
            consecutive_empty = 0;
            if pages_fetched > 1 && added == 0 {
                return Err(Failure::Uncertain);
            }
        }

        let candidate_next = current_page
            .checked_add(1)
            .filter(|p| *p <= MAX_PUBLIC_PAGE_INDEX);
        if voices.len() >= max_voices {
            break (true, true, candidate_next);
        }
        if pages_fetched >= max_pages || candidate_next.is_none() {
            let is_truncated = max_pages > 1 || candidate_next.is_none();
            break (true, is_truncated, candidate_next);
        }
        current_page = candidate_next.unwrap();
    };

    Ok(PublicVoicePage {
        voices,
        page: query.page,
        pages_fetched,
        next_page,
        has_more,
        truncated,
        total_count,
    })
}

fn parse_shared_voice(item: &Value) -> Option<PublicVoice> {
    let id = item
        .get("voice_id")
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)?
        .trim();
    if !valid_id(id) {
        return None;
    }
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .map(|s| clean_text(s, 256))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.to_owned());

    let mut languages = Vec::new();
    let mut seen_langs = HashSet::new();
    let mut fallback_preview = None;
    if let Some(verified) = item.get("verified_languages").and_then(Value::as_array) {
        for entry in verified {
            if let Some(loc) = entry
                .get("locale")
                .or_else(|| entry.get("language"))
                .and_then(Value::as_str)
            {
                push_bounded_lang(&mut languages, &mut seen_langs, loc);
            }
            if fallback_preview.is_none() {
                fallback_preview =
                    sanitize_preview(entry.get("preview_url").and_then(Value::as_str));
            }
        }
    }
    for key in ["locale", "language"] {
        if let Some(lang) = item.get(key).and_then(Value::as_str) {
            push_bounded_lang(&mut languages, &mut seen_langs, lang);
        }
    }
    let labels = item.get("labels");
    if let Some(lang) = labels
        .and_then(|l| l.get("language"))
        .and_then(Value::as_str)
    {
        push_bounded_lang(&mut languages, &mut seen_langs, lang);
    }

    let gender = normalize_gender(&top_or_label(item, labels, "gender"));
    let age = clean_text(&top_or_label(item, labels, "age"), MAX_FILTER_TOKEN_BYTES);
    let tone = clean_text(
        &first_top_or_label(item, labels, &["description", "descriptive", "use_case"]),
        256,
    );
    let preview_url =
        sanitize_preview(item.get("preview_url").and_then(Value::as_str)).or(fallback_preview);

    let category = clean_text(
        item.get("category").and_then(Value::as_str).unwrap_or(""),
        MAX_FILTER_TOKEN_BYTES,
    );
    let accent = clean_text(
        &top_or_label(item, labels, "accent"),
        MAX_FILTER_TOKEN_BYTES,
    );
    let use_case = clean_text(
        &top_or_label(item, labels, "use_case"),
        MAX_FILTER_TOKEN_BYTES,
    );
    let featured = item
        .get("featured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let free_users_allowed = item.get("free_users_allowed").and_then(Value::as_bool);

    Some(PublicVoice {
        voice: Voice {
            id: id.to_owned(),
            name,
            languages,
            gender,
            age,
            tone,
            preview_url,
        },
        category,
        accent,
        use_case,
        featured,
        free_users_allowed,
        access: PublicVoiceAccess::ReadOnlyRequiresAccountGrant,
    })
}

fn top_or_label(item: &Value, labels: Option<&Value>, key: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| label_str(labels, key))
}

fn first_top_or_label(item: &Value, labels: Option<&Value>, keys: &[&str]) -> String {
    for key in keys {
        let val = top_or_label(item, labels, key);
        if !val.is_empty() {
            return val;
        }
    }
    String::new()
}
