use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
        })
        .await?;
    tx.schema()
        .create("posts", |table| {
            table.id();
            table.foreign_id("user_id").constrained();
            table.string("title");
            table.big_integer("views");
        })
        .await?;
    tx.schema()
        .create("comments", |table| {
            table.id();
            table.foreign_id("post_id").constrained();
            table.string("body");
        })
        .await?;
    tx.schema()
        .create("tags", |table| {
            table.id();
            table.string("name");
        })
        .await?;
    tx.schema()
        .create("post_tag", |table| {
            table.foreign_id("post_id").constrained();
            table.foreign_id("tag_id").constrained();
        })
        .await
}
