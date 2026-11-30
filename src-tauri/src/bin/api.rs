#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    qingyu_lib::api::run().await
}
