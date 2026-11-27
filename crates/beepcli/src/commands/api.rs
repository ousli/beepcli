use crate::context::Context;

pub async fn get(ctx: &Context, path: &str, query: &[(String, String)]) -> anyhow::Result<i32> {
    let value = ctx.client.get_raw(path, query).await?;
    ctx.output.print(&value)?;
    Ok(0)
}
