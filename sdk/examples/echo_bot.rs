use stuffchat_bot::{Bot, Client, Context, EventHandler, Message, async_trait};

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
        let Some(content) = msg.content.as_deref() else {
            return;
        };

        if content == "!ping" {
            let _ = ctx.send_typing(&msg.channel_id, true).await;
            let _ = ctx.reply(&msg, "**Pong!** Ready for *Markdown*.").await;
            let _ = ctx.send_typing(&msg.channel_id, false).await;
        } else if content == "!table" {
            let reply = "\
| Feature | Status |
| :--- | :---: |
| Bold & *Italic* | **OK** |
| `inline code` | **OK** |

```rust
println!(\"hello from stuffchat-bot\");
```";
            let _ = ctx.reply(&msg, reply).await;
        }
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

    Bot::new(client).run(EchoBot).await
}
