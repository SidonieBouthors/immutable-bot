use chrono_tz::Tz;
use rand::{SeedableRng, seq::SliceRandom};
use teloxide::{
    payloads::SendPollSetters,
    prelude::{Requester, ResponseResult},
    types::{InputPollOption, Message, MessageOrigin},
};

use crate::{
    BotState,
    db::{Quote, VoteSubject},
    handlers::voting,
    utils::format_user_display,
};

const POLL_PREFIX: &str = "Who said this? (≖_≖)\n";
const POLL_QUESTION_MAX: usize = 300;

fn max_quote_chars() -> usize {
    POLL_QUESTION_MAX - POLL_PREFIX.chars().count() - 2 // two surrounding quote marks
}

fn build_poll_question(quote_text: &str) -> String {
    format!("{POLL_PREFIX}\"{quote_text}\"")
}

fn parse_poll_question(question: &str) -> Option<&str> {
    question
        .strip_prefix(POLL_PREFIX)?
        .strip_prefix('"')?
        .strip_suffix('"')
}

pub async fn handle_quote(bot: teloxide::Bot, msg: Message, state: BotState) -> ResponseResult<()> {
    let Some(replied_msg) = msg.reply_to_message() else {
        bot.send_message(
            msg.chat.id,
            "⚠️ Please reply to a message with /quote to save it ꉂ(˵˃ ᗜ ˂˵)",
        )
        .await?;
        return Ok(());
    };

    let excerpt_quote = msg.quote().map(|q| q.text.as_str());

    let text = excerpt_quote
        .or(replied_msg.text())
        .or(replied_msg.caption());

    let is_excerpt = excerpt_quote.is_some();

    let Some(text) = text else {
        bot.send_message(
            msg.chat.id,
            "⚠️ Can only save text messages or media captions (ᵕ—ᴗ—)",
        )
        .await?;
        return Ok(());
    };

    if text.chars().count() > max_quote_chars() {
        bot.send_message(
            msg.chat.id,
            format!(
                "⚠️ That message is too long to save as a quote (max {} characters) (⊙ _ ⊙ )",
                max_quote_chars()
            ),
        )
        .await?;
        return Ok(());
    }

    let (user_id, username);
    let original_date = replied_msg.date;
    let chat_id = msg.chat.id.0;

    match replied_msg.forward_origin() {
        Some(MessageOrigin::User {
            date: _,
            sender_user,
        }) => {
            user_id = sender_user.id.0 as i64;
            username = sender_user.username.clone();
        }
        Some(MessageOrigin::HiddenUser {
            date: _,
            sender_user_name,
        }) => {
            // Message was forwarded from a user with hidden forwarding settings
            user_id = 0;
            username = Some(sender_user_name.to_string());
        }
        _ => {
            user_id = replied_msg.from.clone().map(|u| u.id.0 as i64).unwrap_or(0);
            username = replied_msg.from.clone().and_then(|u| u.username);
        }
    };

    let result = sqlx::query(
            "INSERT INTO quotes (chat_id, user_id, username, message_text, message_date, is_excerpt) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(chat_id)
        .bind(user_id)
        .bind(username.as_deref())
        .bind(text)
        .bind(original_date)
        .bind(is_excerpt)
        .execute(&state.db)
        .await;

    match result {
        Ok(_) => {
            let user_display = username
                .map(|u| format!("@{}", u))
                .unwrap_or_else(|| format!("User {}", user_id));

            bot.send_message(
                msg.chat.id,
                format!("✅ Quote saved from {}!", user_display),
            )
            .await?;
        }
        Err(e) => {
            log::error!("Database error: {}", e);
            bot.send_message(msg.chat.id, "❌ Failed to save quote (⊙ _ ⊙ )")
                .await?;
        }
    }

    Ok(())
}

pub async fn handle_guesswho(
    bot: teloxide::Bot,
    msg: Message,
    state: BotState,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;

    // Get all unique users who have quotes
    let users: Vec<(i64, Option<String>)> =
        sqlx::query_as("SELECT DISTINCT user_id, username FROM quotes WHERE chat_id = ?")
            .bind(chat_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

    if users.len() < 2 {
        bot.send_message(
            msg.chat.id,
            "⚠️ Need at least 2 people with saved quotes to play! ٩( ᐖ )人( ᐛ )و",
        )
        .await?;
        return Ok(());
    }

    // Get a random quote
    let quote: Option<Quote> = sqlx::query_as(
        "SELECT id, chat_id, user_id, username, message_text, message_date FROM quotes WHERE chat_id = ? ORDER BY RANDOM() LIMIT 1",
    )
    .bind(chat_id)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);

    let quote = match quote {
        Some(q) => q,
        None => {
            bot.send_message(msg.chat.id, "❌ No quotes found in database")
                .await?;
            return Ok(());
        }
    };

    // Create poll options: correct answer + random other users
    let correct_answer = format_user_display(quote.user_id, quote.username.as_deref());

    let mut options = vec![correct_answer.clone()];
    let mut rng = rand::rngs::StdRng::from_entropy();

    // Add up to 9 other random users as options (10 options is the max)
    let other_users: Vec<String> = users
        .iter()
        .filter(|(id, _)| *id != quote.user_id)
        .map(|(id, username)| format_user_display(*id, username.as_deref()))
        .collect();

    let num_options = std::cmp::min(9, other_users.len());
    let mut selected_others: Vec<String> = other_users
        .choose_multiple(&mut rng, num_options)
        .cloned()
        .collect();

    options.append(&mut selected_others);

    // Shuffle options so correct answer isn't always first
    options.shuffle(&mut rng);

    // Find the correct answer index
    let correct_option_id = options
        .iter()
        .position(|opt| opt == &correct_answer)
        .unwrap_or(0) as u8;

    let target_tz: Tz = match "Europe/Paris".parse() {
        Ok(tz) => tz,
        Err(_) => {
            log::error!("Failed to parse timezone identifier.");
            Tz::UTC
        }
    };
    let local_datetime = quote.message_date.with_timezone(&target_tz);
    let formatted_date = local_datetime.format("%b %d, %Y at %I:%M %p").to_string();

    let poll_options: Vec<InputPollOption> =
        options.into_iter().map(InputPollOption::new).collect();

    // Send the poll
    bot.send_poll(
        msg.chat.id,
        build_poll_question(&quote.message_text),
        poll_options,
    )
    .is_anonymous(false)
    .type_(teloxide::types::PollType::Quiz)
    .correct_option_id(correct_option_id)
    .explanation(format!("🗓️ Quote from {}", formatted_date))
    .await?;

    Ok(())
}

pub async fn handle_yeet(bot: teloxide::Bot, msg: Message, state: BotState) -> ResponseResult<()> {
    let Some(replied) = msg.reply_to_message() else {
        bot.send_message(msg.chat.id, "⚠️ Reply to a quote poll with /yeet")
            .await?;
        return Ok(());
    };

    // Only polls sent by this bot
    let me = bot.get_me().await?;
    let from_bot = replied.from.as_ref().is_some_and(|u| u.id == me.id);

    let Some((poll, quote_text)) = replied
        .poll()
        .filter(|_| from_bot)
        .and_then(|p| parse_poll_question(&p.question).map(|t| (p, t)))
    else {
        bot.send_message(msg.chat.id, "⚠️ That's not a quote poll (´-ε-｀)")
            .await?;
        return Ok(());
    };

    // Correct option is the quote's author
    let Some(author_display) = poll
        .correct_option_id
        .and_then(|i| poll.options.get(i as usize))
        .map(|o| o.text.clone())
    else {
        bot.send_message(msg.chat.id, "⚠️ Can't tell who that quote is from (ó﹏ò｡)")
            .await?;
        return Ok(());
    };

    let candidates: Vec<Quote> = sqlx::query_as(
        "SELECT id, chat_id, user_id, username, message_text, message_date
         FROM quotes WHERE chat_id = ? AND message_text = ?",
    )
    .bind(msg.chat.id.0)
    .bind(quote_text)
    .fetch_all(&state.db)
    .await
    .unwrap_or_else(|e| {
        log::error!("yeet lookup failed: {e}");
        Vec::new()
    });

    let matches: Vec<&Quote> = candidates
        .iter()
        .filter(|q| format_user_display(q.user_id, q.username.as_deref()) == author_display)
        .collect();

    let Some(first) = matches.first() else {
        bot.send_message(msg.chat.id, "⚠️ That quote is already gone (⇀‸↼‶)")
            .await?;
        return Ok(());
    };

    let subject = VoteSubject::Quote {
        text: quote_text.to_string(),
        user_id: first.user_id,
        author: author_display.clone(),
    };
    let title = format!("Remove this quote by {author_display}?\n\"{quote_text}\"");

    voting::open_vote(&bot, &msg, &state, subject, title).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_plain_text() {
        let q = build_poll_question("hello there");
        assert_eq!(parse_poll_question(&q), Some("hello there"));
    }

    #[test]
    fn round_trips_text_containing_quotes() {
        let text = r#"he said "hi" and left"#;
        let q = build_poll_question(text);
        assert_eq!(parse_poll_question(&q), Some(text));
    }

    #[test]
    fn round_trips_emoji_and_newlines() {
        let text = "⚠\u{fe0f} line one\nline two (￣ヘ￣)";
        let q = build_poll_question(text);
        assert_eq!(parse_poll_question(&q), Some(text));
    }

    #[test]
    fn rejects_invalid_questions() {
        assert_eq!(parse_poll_question("What's your favorite color?"), None);
        assert_eq!(parse_poll_question(""), None);
    }

    #[test]
    fn max_length_quote_fits_in_a_poll_question() {
        let text = "a".repeat(max_quote_chars());
        assert_eq!(
            build_poll_question(&text).chars().count(),
            POLL_QUESTION_MAX
        );
    }
}
