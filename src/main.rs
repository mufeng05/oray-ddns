use anyhow::Result;
use flexi_logger::{Cleanup, Criterion, Duplicate, Logger, Naming};
use hickory_resolver::Resolver;
use hickory_resolver::config::*;
use hickory_resolver::name_server::TokioConnectionProvider;
use log::{error, info};
use std::net::IpAddr;
use std::time::{Duration, Instant};
use tokio::time::interval;
use tokio::time::sleep;

const USERNAME: &str = "username";
const PASSWORD: &str = "password";
const HOST: &str = "example.com";

const CHECK_INTERVAL_SECS: u64 = 600; // 10 分钟
const FORCE_INTERVAL_SECS: u64 = 3600; // 1 小时
const HTTP_TIMEOUT_SECS: u64 = 10; // 请求超时

async fn resolve_host(
    resolver: &Resolver<TokioConnectionProvider>,
    host: &str,
) -> Result<Vec<IpAddr>> {
    let lookup = resolver.lookup_ip(host).await?;
    Ok(lookup.iter().collect())
}

async fn fetch_current_ip(client: &reqwest::Client) -> Result<IpAddr> {
    let ip_text = client
        .get("http://api.ipify.org")
        .send()
        .await?
        .text()
        .await?;
    Ok(ip_text.trim().parse()?)
}

async fn update_dns_record(client: &reqwest::Client, host: &str, ip: &IpAddr) -> Result<String> {
    let url = format!(
        "http://ddns.oray.com/ph/update?hostname={}&myip={}",
        host, ip
    );
    let res = client
        .get(&url)
        .basic_auth(USERNAME, Some(PASSWORD))
        .send()
        .await?
        .text()
        .await?;
    Ok(res)
}

#[tokio::main]
async fn main() -> Result<()> {
    // 初始化 flexi_logger，按天滚动日志，保留最近 7 天日志
    Logger::try_with_str("info")?
        .log_to_file(flexi_logger::FileSpec::default().directory("logs")) // 日志文件目录
        .duplicate_to_stdout(Duplicate::Info)
        .rotate(
            Criterion::AgeOrSize(flexi_logger::Age::Day, 10_000_000), // 每天或文件超过 10MB
            Naming::Timestamps,
            Cleanup::KeepLogFiles(7), // 保留最近 7 个日志文件
        )
        .start()?;

    info!("[启动] 程序启动");

    let resolver = Resolver::builder_with_config(
        ResolverConfig::default(),
        TokioConnectionProvider::default(),
    )
    .build();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
        .build()?;

    // --- 启动时立即执行一次 ---
    match fetch_current_ip(&client).await {
        Ok(ip) => match resolve_host(&resolver, HOST).await {
            Ok(dns_ips) => {
                if !dns_ips.contains(&ip) {
                    match update_dns_record(&client, HOST, &ip).await {
                        Ok(_) => info!("[启动] DNS 更新成功: {}", ip),
                        Err(e) => error!("[启动] DNS 更新失败: {:#}", e),
                    }
                } else {
                    info!("[启动] DNS 已是最新 {}", ip);
                }
            }
            Err(e) => error!("[启动] DNS 解析失败: {:#}", e),
        },
        Err(e) => error!("[启动] 获取公网 IP 失败: {:#}", e),
    }

    tokio::time::sleep(Duration::from_secs(CHECK_INTERVAL_SECS)).await;

    let mut timer = interval(Duration::from_secs(CHECK_INTERVAL_SECS));
    let mut last_force = Instant::now();

    loop {
        timer.tick().await;

        let mut need_update = false;
        let mut forced = false;

        // 每周期获取 IP
        let current_ip = match fetch_current_ip(&client).await {
            Ok(ip) => ip,
            Err(e) => {
                error!("[循环检查] 获取公网 IP 失败: {:#}", e);
                sleep(Duration::from_secs(60)).await;
                continue;
            }
        };

        // 每 10 分钟检查 DNS
        match resolve_host(&resolver, HOST).await {
            Ok(dns_ips) => {
                if !dns_ips.contains(&current_ip) {
                    need_update = true;
                    info!("[循环检查] 检测到 IP 变更，准备更新 DNS: {}", current_ip);
                } else {
                    // info!("DNS 已是最新: {}", current_ip);
                }
            }
            Err(e) => error!("[循环检查] DNS 解析失败: {:#}", e),
        }

        // 每 1 小时强制更新一次
        if last_force.elapsed() >= Duration::from_secs(FORCE_INTERVAL_SECS) {
            need_update = true;
            forced = true;
            last_force = Instant::now();
        }

        if need_update {
            match update_dns_record(&client, HOST, &current_ip).await {
                Ok(_) => info!(
                    "[循环检查] DNS 更新成功 [{}]: {}",
                    if forced { "强制" } else { "检测" },
                    current_ip
                ),
                Err(e) => error!(
                    "[循环检查] DNS 更新失败 [{}]: {:#}",
                    if forced { "强制" } else { "检测" },
                    e
                ),
            }
        }
    }
}
