use crate::context::Context;
use crate::format::{Table, truncate};

pub async fn run(ctx: &Context) -> anyhow::Result<i32> {
    let accounts = ctx.client.accounts().await?;
    if !ctx.output.is_human() {
        ctx.output.print(&accounts)?;
        return Ok(0);
    }
    let mut table = Table::new(&["NETWORK", "USER", "STATUS", "ACCOUNT ID"]);
    for a in &accounts {
        let status = match &a.status_text {
            Some(text) if !a.is_connected() && !text.is_empty() => truncate(&format!("{} ({text})", a.status), 50),
            _ => a.status.clone(),
        };
        table.row(vec![
            a.network_name().to_owned(),
            a.user.display_name().to_owned(),
            status,
            a.account_id.clone(),
        ]);
    }
    if table.is_empty() {
        println!("No accounts.");
    } else {
        table.print();
    }
    Ok(0)
}
