use serde_json::Value;
use std::env;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Ubah ke false kalau mau sinyal masuk tanpa filter tren EMA30
const PAKAI_FILTER_EMA30: bool = true;
// Jarak stop loss di luar EMA30, dalam kelipatan ATR
const MULTIPLIER_ATR_SL: f64 = 0.5;

struct Candle {
    tutup: u64,
    high: f64,
    low: f64,
    close: f64,
}

struct Rencana {
    entry: f64,
    sl: f64,
    tp1: f64,
    tp2: f64,
    tp3: f64,
}

struct Analisa {
    bias: &'static str,
    bias_sebelum: &'static str,
    jarak_persen: f64,
    sinyal: Option<&'static str>,
    zona_bawah: f64,
    zona_atas: f64,
    high20: f64,
    low20: f64,
    rencana: Option<Rencana>,
}

struct Telegram {
    token: String,
    chat_id: String,
}

fn sekarang_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn jam_wib_teks(ms: u64) -> String {
    let detik = ms / 1000 + 7 * 3600;
    format!("{:02}:{:02}", (detik % 86400) / 3600, (detik % 3600) / 60)
}

fn kirim_telegram(tg: &Telegram, teks: &str) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendMessage", tg.token);
    let respons = reqwest::blocking::Client::new()
        .get(url)
        .query(&[("chat_id", tg.chat_id.as_str()), ("text", teks)])
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(|e| format!("Gagal kirim ke Telegram: {}", e.without_url()))?;

    if respons.status().is_success() {
        Ok(())
    } else {
        Err(format!("Telegram menolak pesan (kode {})", respons.status()))
    }
}

fn ambil_candle(simbol: &str, interval: &str) -> Result<Vec<Candle>, String> {
    let respons = reqwest::blocking::Client::new()
        .get("https://data-api.binance.vision/api/v3/klines")
        .query(&[("symbol", simbol), ("interval", interval), ("limit", "300")])
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(|e| format!("Gagal terhubung: {}", e))?;

    let data: Value = respons
        .json()
        .map_err(|e| format!("Respons tidak valid: {}", e))?;

    let array = match data.as_array() {
        Some(a) => a,
        None => {
            let pesan = data["msg"].as_str().unwrap_or("Respons tidak dikenal");
            return Err(format!("Binance menjawab: {}", pesan));
        }
    };

    let mut hasil = Vec::new();
    for item in array {
        let angka = |i: usize| -> f64 {
            item[i].as_str().unwrap_or("0").parse().unwrap_or(0.0)
        };
        hasil.push(Candle {
            tutup: item[6].as_u64().unwrap_or(0),
            high: angka(2),
            low: angka(3),
            close: angka(4),
        });
    }

    // Buang candle terakhir karena masih berjalan (belum close)
    hasil.pop();
    Ok(hasil)
}

fn ema(data: &[f64], periode: usize) -> Vec<f64> {
    let k = 2.0 / (periode as f64 + 1.0);
    let mut hasil: Vec<f64> = Vec::with_capacity(data.len());
    for (i, harga) in data.iter().enumerate() {
        if i == 0 {
            hasil.push(*harga);
        } else {
            let sebelumnya = hasil[i - 1];
            hasil.push(harga * k + sebelumnya * (1.0 - k));
        }
    }
    hasil
}

fn atr(candle: &[Candle], periode: usize) -> f64 {
    let mulai = candle.len() - periode;
    let mut total = 0.0;
    for i in mulai..candle.len() {
        let tr = (candle[i].high - candle[i].low)
            .max((candle[i].high - candle[i - 1].close).abs())
            .max((candle[i].low - candle[i - 1].close).abs());
        total += tr;
    }
    total / periode as f64
}

fn tentukan_bias(e5: f64, e10: f64, e30: f64) -> &'static str {
    if e5 > e10 && e10 > e30 {
        "LONG"
    } else if e5 < e10 && e10 < e30 {
        "SHORT"
    } else {
        "NETRAL"
    }
}

fn analisa(candle: &[Candle]) -> Option<Analisa> {
    if candle.len() < 40 {
        return None;
    }

    let harga: Vec<f64> = candle.iter().map(|c| c.close).collect();
    let e5 = ema(&harga, 5);
    let e10 = ema(&harga, 10);
    let e30 = ema(&harga, 30);
    let n = harga.len() - 1;

    let bias = tentukan_bias(e5[n], e10[n], e30[n]);
    let bias_sebelum = tentukan_bias(e5[n - 1], e10[n - 1], e30[n - 1]);
    let jarak_persen = (e5[n] - e30[n]) / e30[n] * 100.0;

    let silang_naik = e5[n - 1] <= e10[n - 1] && e5[n] > e10[n];
    let silang_turun = e5[n - 1] >= e10[n - 1] && e5[n] < e10[n];

    let sinyal = if silang_naik && (!PAKAI_FILTER_EMA30 || e10[n] > e30[n]) {
        Some("LONG")
    } else if silang_turun && (!PAKAI_FILTER_EMA30 || e10[n] < e30[n]) {
        Some("SHORT")
    } else {
        None
    };

    let atr14 = atr(candle, 14);
    let jendela = &candle[candle.len() - 20..];
    let high20 = jendela.iter().map(|c| c.high).fold(f64::MIN, f64::max);
    let low20 = jendela.iter().map(|c| c.low).fold(f64::MAX, f64::min);

    let zona_bawah = e10[n].min(e30[n]);
    let zona_atas = e10[n].max(e30[n]);
    let tengah = (e10[n] + e30[n]) / 2.0;

    let rencana = match bias {
        "LONG" => {
            let entry = tengah;
            let sl = e30[n] - MULTIPLIER_ATR_SL * atr14;
            let r = entry - sl;
            Some(Rencana {
                entry,
                sl,
                tp1: entry + r,
                tp2: entry + 2.0 * r,
                tp3: entry + 3.0 * r,
            })
        }
        "SHORT" => {
            let entry = tengah;
            let sl = e30[n] + MULTIPLIER_ATR_SL * atr14;
            let r = sl - entry;
            Some(Rencana {
                entry,
                sl,
                tp1: entry - r,
                tp2: entry - 2.0 * r,
                tp3: entry - 3.0 * r,
            })
        }
        _ => None,
    };

    Some(Analisa {
        bias,
        bias_sebelum,
        jarak_persen,
        sinyal,
        zona_bawah,
        zona_atas,
        high20,
        low20,
        rencana,
    })
}

fn ringkas_rencana(a: &Analisa) -> String {
    match &a.rencana {
        Some(r) => format!(
            "Zona entry {:.4} - {:.4}\nEntry {:.4}\nStop loss {:.4}\nTP1 {:.4}\nTP2 {:.4}\nTP3 {:.4}",
            a.zona_bawah, a.zona_atas, r.entry, r.sl, r.tp1, r.tp2, r.tp3
        ),
        None => format!(
            "Belum ada arah jelas (EMA campuran).\nLONG kalau close di atas {:.4}\nSHORT kalau close di bawah {:.4}",
            a.high20, a.low20
        ),
    }
}

fn main() {
    // Pengaturan dibaca dari environment (diatur di file workflow GitHub)
    let koin_teks = env::var("COINS").unwrap_or_else(|_| "btc,eth,sol".to_string());
    let interval = env::var("INTERVAL").unwrap_or_else(|_| "4h".to_string());
    let jendela_menit: u64 = env::var("JENDELA_MENIT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(15);
    let jam_ringkasan: Vec<u64> = env::var("RINGKASAN_JAM_WIB")
        .unwrap_or_else(|_| "7,19".to_string())
        .split(',')
        .filter_map(|j| j.trim().parse().ok())
        .collect();
    let paksa_ringkasan = env::var("PAKSA_RINGKASAN")
        .map(|v| v == "true")
        .unwrap_or(false);

    let token = env::var("TELEGRAM_TOKEN").unwrap_or_default().trim().to_string();
    let chat_id = env::var("TELEGRAM_CHAT_ID").unwrap_or_default().trim().to_string();
    if token.is_empty() || chat_id.is_empty() {
        println!("TELEGRAM_TOKEN atau TELEGRAM_CHAT_ID belum diisi di GitHub Secrets.");
        std::process::exit(1);
    }
    let tg = Telegram { token, chat_id };

    let koin: Vec<String> = koin_teks
        .split(',')
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    if koin.is_empty() {
        println!("Tidak ada koin yang diatur.");
        std::process::exit(1);
    }

    let sekarang = sekarang_ms();
    let jam_wib = ((sekarang / 1000 + 7 * 3600) % 86400) / 3600;
    let menit_sekarang = ((sekarang / 1000) % 3600) / 60;
    let waktunya_ringkasan =
        paksa_ringkasan || (jam_ringkasan.contains(&jam_wib) && menit_sekarang < jendela_menit);

    let mut pesan_alarm: Vec<String> = Vec::new();
    let mut ringkasan: Vec<String> = Vec::new();
    let mut gagal = 0;

    for k in &koin {
        let simbol = format!("{}USDT", k.to_uppercase());

        let candle = match ambil_candle(&simbol, &interval) {
            Ok(c) => c,
            Err(e) => {
                println!("{}: {}", simbol, e);
                gagal += 1;
                continue;
            }
        };

        let a = match analisa(&candle) {
            Some(a) => a,
            None => {
                println!("{}: data belum cukup", simbol);
                gagal += 1;
                continue;
            }
        };

        let terakhir = candle.last().unwrap();
        let harga = terakhir.close;
        let umur_menit = sekarang.saturating_sub(terakhir.tutup) / 60000;
        let baru = umur_menit < jendela_menit;

        println!(
            "{} | harga {:.4} | bias {} | candle terakhir close {} menit lalu",
            simbol, harga, a.bias, umur_menit
        );

        ringkasan.push(format!(
            "{} | Harga {:.4}\nBIAS {} ({:+.2}%)\n{}",
            simbol,
            harga,
            a.bias,
            a.jarak_persen,
            ringkas_rencana(&a)
        ));

        // Alarm hanya untuk candle yang baru saja close
        if baru {
            if a.bias != a.bias_sebelum {
                pesan_alarm.push(format!(
                    "BIAS {} berubah: {} -> {}\nHarga {:.4} ({})\n{}\nHanya informasi, bukan saran trading.",
                    simbol,
                    a.bias_sebelum,
                    a.bias,
                    harga,
                    interval,
                    ringkas_rencana(&a)
                ));
            }
            if let Some(arah) = a.sinyal {
                pesan_alarm.push(format!(
                    "SINYAL MASUK {} {}\nHarga {:.4} ({})\n{}\nHanya informasi, bukan saran trading.",
                    arah,
                    simbol,
                    harga,
                    interval,
                    ringkas_rencana(&a)
                ));
            }
        }
    }

    let mut kirim_gagal = false;

    for teks in &pesan_alarm {
        if let Err(e) = kirim_telegram(&tg, teks) {
            println!("{}", e);
            kirim_gagal = true;
        }
    }

    let mut ringkasan_terkirim = false;
    if waktunya_ringkasan && !ringkasan.is_empty() {
        let teks = format!(
            "RINGKASAN BIAS ({}) {} WIB\n\n{}\n\nHanya informasi, bukan saran trading.",
            interval,
            jam_wib_teks(sekarang),
            ringkasan.join("\n\n")
        );
        // Batas panjang pesan Telegram sekitar 4096 karakter
        let teks: String = teks.chars().take(4000).collect();
        match kirim_telegram(&tg, &teks) {
            Ok(_) => ringkasan_terkirim = true,
            Err(e) => {
                println!("{}", e);
                kirim_gagal = true;
            }
        }
    }

    println!(
        "Selesai. Alarm dikirim: {} | Ringkasan dikirim: {}",
        pesan_alarm.len(),
        ringkasan_terkirim
    );

    if kirim_gagal || gagal == koin.len() {
        std::process::exit(1);
    }
}