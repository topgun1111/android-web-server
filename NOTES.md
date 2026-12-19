# Devir notu (Rust Server Advanced)

Güncel durum, bir sonraki sohbetin tek dosyadan başlaması için. Ayrıntı: `docs/RUST_SERVER_ADVANCED_AUDIT.md` (yol haritası + ledger).

## Durum (2026-12-19)
- Dal: `rust-server-advanced`. Son sürüm: Advanced 0.2.8 (P4 veritabanı).
- P1, P2, P3, P6, P4 kodu yayınlandı. Kapılar kanıtla KAPANMADI: P2.QA listesi (telefon + Cloudflare + Windows), P3 ve P4 cihaz kontrolleri açık.
- P5 (çoklu site) ve P7 (otomasyon) sırada, henüz başlamadı.

## P4'te ne var
- SQLite/PDO iki platformda; dosyalar site dışında (`getenv('RWS_DB_DIR')`; Android `/db`).
- `runner --db <klasör> list|check|backup|restore`; Android `DatabaseScreen.java`, Windows `Database.cs`.
- Motor kodu: `engine/src/database/`. MariaDB paketi YAPILMADI (onay gerekir).

## Sırada
1. P2.QA + P3/P4 cihaz kontrolleri (kullanıcı, gerçek telefon).
2. P5 çoklu site, sonra P7.

## Dikkat
- Release: yalnız `[publish advanced]` commit'i; önce test commit'i ile CI yeşil olmalı.
- Java/C# yerelde derlenmez; ilk derleme CI'da.
- Her faz bitince release çıkar (kullanıcı tercihi).
