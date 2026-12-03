#!/usr/bin/env python3
"""Python 3.8+ and curl; copy this file to another host and run it directly.

    python3 compare_site_speed.py --label shanghai-telecom --rounds 5

Measures individual HTTP transfers, not browser rendering or whole-page load.
"""

import argparse
import csv
from datetime import datetime, timezone
from pathlib import Path
import shutil
import socket
import statistics
import subprocess
import sys
from urllib.parse import urlsplit


SITES = (
    ("EdgeOne", "https://put.run"),
    ("Current", "https://qynotes.com"),
)
PATHS = ("/", "/en/", "/site/site.css", "/site/site.js", "/site/hero.webp")
METRICS = (
    "http_code", "time_namelookup", "time_connect", "time_appconnect",
    "time_starttransfer", "time_total", "size_download", "remote_ip",
    "http_version", "num_redirects", "url_effective", "content_type",
)
FIELDS = (
    "utc", "label", "round", "site", "path", "ok", "curl_exit",
) + METRICS + ("error",)


def measure(url, timeout):
    result = subprocess.run(
        [
            "curl", "-q", "--silent", "--show-error", "--location",
            "--max-redirs", "5", "--max-time", str(timeout),
            "--noproxy", "*", "--compressed",
            "--proto", "=http,https", "--proto-redir", "=http,https",
            "--output", str(Path("NUL") if sys.platform == "win32" else Path("/dev/null")),
            "--write-out", "\t".join("%{" + key + "}" for key in METRICS), url,
        ],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        timeout=timeout + 5,
    )
    values = result.stdout.rstrip("\r\n").split("\t")
    data = dict(zip(METRICS, values))
    data["curl_exit"] = result.returncode
    data["error"] = result.stderr.strip()
    try:
        data["ok"] = (
            result.returncode == 0
            and 200 <= int(data["http_code"]) < 300
            and float(data["size_download"]) > 0
            and len(values) == len(METRICS)
        )
        for key in METRICS[1:6]:
            float(data[key])
    except (KeyError, ValueError):
        data["ok"] = False
    if not data["ok"] and not data["error"]:
        data["error"] = "HTTP status, empty response, or curl metrics invalid"
    return data


def summarize(rows):
    print("\n耗时单位 ms；仅统计成功的非空 2xx 响应。")
    print("path                 site       success    TTFB median   total median   total max")
    for path in PATHS:
        for site, _ in SITES:
            samples = [r for r in rows if r["path"] == path and r["site"] == site]
            good = [r for r in samples if r["ok"]]
            if good:
                ttfb = [float(r["time_starttransfer"]) * 1000 for r in good]
                total = [float(r["time_total"]) * 1000 for r in good]
                timings = f"{statistics.median(ttfb):12.1f} {statistics.median(total):14.1f} {max(total):11.1f}"
            else:
                timings = "           -              -           -"
            print(f"{path:20} {site:10} {len(good):2}/{len(samples):<5} {timings}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=5, help="每个资源每站请求次数，默认 5")
    parser.add_argument("--timeout", type=float, default=20, help="每次请求超时秒数，默认 20")
    parser.add_argument("--label", default=socket.gethostname(), help="主机位置/运营商标签")
    parser.add_argument("--output", type=Path, help="CSV 路径；默认保存到当前目录，不覆盖已有文件")
    args = parser.parse_args(argv)
    if args.rounds < 1 or not 0 < args.timeout < float("inf"):
        parser.error("rounds 必须为正整数，timeout 必须为有限正数")
    if not shutil.which("curl"):
        parser.error("未找到 curl，请先安装 curl 并放入 PATH")
    output = args.output or Path(datetime.now(timezone.utc).strftime("site-speed-%Y%m%dT%H%M%S.%fZ.csv"))
    try:
        handle = output.open("x", newline="", encoding="utf-8-sig")
    except OSError as error:
        parser.error(str(error))

    print(f"测试标签：{args.label}；每站每资源 {args.rounds} 次；单次超时 {args.timeout:g}s")
    print("每次建立新连接；交替请求、不重试、不加随机参数；忽略 curl 配置及代理环境变量。")
    print("系统 VPN/TUN 仍可能影响路由；DNS/CDN 缓存会自然预热；不测浏览器渲染。")
    print(subprocess.run(["curl", "-q", "--version"], capture_output=True, text=True).stdout.splitlines()[0])
    print(f"CSV：{output.resolve()}")
    rows = []
    interrupted = False
    with handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS)
        writer.writeheader()
        try:
            for round_number in range(1, args.rounds + 1):
                for path in PATHS:
                    for site, base in SITES if round_number % 2 else reversed(SITES):
                        row = {
                            "utc": datetime.now(timezone.utc).isoformat(), "label": args.label,
                            "round": round_number, "site": site, "path": path,
                        }
                        try:
                            row.update(measure(base + path, args.timeout))
                        except (OSError, subprocess.TimeoutExpired) as error:
                            row.update(ok=False, error=str(error), curl_exit=-1)
                        rows.append(row)
                        writer.writerow(row)
                        handle.flush()
                        state = f"{float(row['time_total']) * 1000:.1f}ms" if row["ok"] else f"FAIL {row.get('http_code', '-')} {row['error']}"
                        print(f"[{round_number}/{args.rounds}] {site:7} {path:20} {state}", flush=True)
        except KeyboardInterrupt:
            interrupted = True
            print("\n已中断；已完成的样本保留在 CSV 中。")
    summarize(rows)
    for site, base in SITES:
        ips = sorted({r["remote_ip"] for r in rows if r["site"] == site and r.get("remote_ip")})
        print(f"{site} ({urlsplit(base).hostname}) IP：{', '.join(ips) or '-'}")
    print("CSV 的 time_* 单位为秒；TTFB 包含 DNS、建连、TLS 和重定向耗时。")
    return 130 if interrupted else int(any(not r["ok"] for r in rows))


if __name__ == "__main__":
    sys.exit(main())
