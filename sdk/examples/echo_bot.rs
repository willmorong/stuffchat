use stuffchat_bot::{Bot, BotCommand, Client, Context, EventHandler, Message, async_trait};

struct EchoBot;

#[async_trait]
impl EventHandler for EchoBot {
    async fn on_ready(&self, ctx: &Context, session_id: &str) {
        log::info!(
            "EchoBot connected (user_id={}, session_id={})",
            ctx.self_user_id(),
            session_id
        );
    }

    async fn on_message(&self, ctx: &Context, msg: Message) {
        let Some((cmd, args)) = msg.parse_command() else {
            return;
        };

        let _ = ctx.send_typing(&msg.channel_id, true).await;
        match cmd {
            "help" => {
                let reply = "\
### Available Commands
- `/help` — Show available commands
- `/new` — Start a new conversation
- `/model <name>` — Switch the active model";
                let _ = ctx.reply(&msg, reply).await;
            }
            "new" => {
                let _ = ctx.reply(&msg, "Started a **new** conversation.").await;
            }
            "model" => {
                let reply = if args.is_empty() {
                    "Usage: `/model <name>`".to_string()
                } else {
                    format!("Switched active model to `{args}`.")
                };
                let _ = ctx.reply(&msg, reply).await;
            }
            _ => {}
        }
        let _ = ctx.send_typing(&msg.channel_id, false).await;
    }
}

#[tokio::main]
async fn main() -> stuffchat_bot::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let base_url =
        std::env::var("STUFFCHAT_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into());
    let username = std::env::var("STUFFCHAT_BOT_USER").expect("set STUFFCHAT_BOT_USER");
    let password = std::env::var("STUFFCHAT_BOT_PASSWORD").expect("set STUFFCHAT_BOT_PASSWORD");

    let client = Client::login(&base_url, username, password).await?;
    let me = client.me().await?;
    log::info!("Logged in as {} (is_bot={})", me.username, me.is_bot);

    let commands = vec![
        BotCommand::new("help", "Show available commands"),
        BotCommand::new("new", "Start a new conversation"),
        BotCommand::new("model", "Switch the active model").with_usage("<name>"),
    ];

    Bot::new(client).with_commands(commands).run(EchoBot).await
}
