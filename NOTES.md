# Devir notu: Rust Server Advanced

Yeni bir sohbet önce bu dosyayı okusun. Ayrıntılı yol haritası ve kanıt kaydı (ledger): `docs/RUST_SERVER_ADVANCED_AUDIT.md`. Depo kuralları: `AGENTS.md`.
Son güncelleme: 2026-12-19, sürüm Advanced 0.2.9 (P5 çoklu site).

## 1. Proje nedir
Telefondan (Android) ve Windows'tan küçük PHP sitelerini (Gölkent okul sitesi) yayınlayan sunucu. Rust motoru HTTP'yi karşılar, PHP işleri php-fpm (Android, PRoot içinde) ya da php-cgi (Windows) işçilerine gider. Site, Cloudflare tüneliyle `ufukvatan.com.tr` adresinden açılır; tek adres, 8080 portu (Stable ya da Advanced hangisi çalışıyorsa o). Advanced'ın kendi varsayılan portu 8090'dır, 8080 doluysa buna düşer.

- Depo: `topgun1111/android-web-server`, dal: `rust-server-advanced` (Stable'a ve `rust-engine` dalına dokunulmaz).
- Advanced kimliği: Android paketi `dev.localweb.server.rust.advanced`, ayrı Windows kurulumu, mor logo, `rust-advanced-v*` etiketli releaseler.

## 2. Faz durumu
| Faz | Konu | Durum |
|---|---|---|
| P1 | Rust HTTP + PHP temeli | Yayında (0.2.0), cihaz ölçümü eksik |
| P2 | Dayanıklılık/güvenlik | Kod yayında; sahibi kabul etti, **P2.QA listesi (madde 1-11) kanıtsız açık** |
| P3 | İzleme ve günlükler | Yayında (0.2.7), cihaz kontrolleri açık |
| P6 | Hız/protokol | Yayında (0.2.6, sırasız yapıldı) |
| P4 | Veritabanı (SQLite) | Yayında (0.2.8), kapı geçmedi (aşağıda) |
| P5 | Çoklu site | Yayında (0.2.9): her site ayrı süreç; cihaz/ikinci gerçek site denenmedi |
| P7 | Zamanlama/yedek otomasyonu | Başlamadı |

Sıra: 1 → 2 → 3 → 6 → 4 → 5 → 7.

## 3. P4 (son iş) özeti
- SQLite sadece dosyadır: sunucu/port yok. PHP, PDO ile açar.
- Dosyalar site dışında: `getenv('RWS_DB_DIR')`. Android'de `/db` (PRoot içinde `files/databases` bağlanır), Windows'ta `%LOCALAPPDATA%\Rust Web Server Advanced\databases`.
- Motor: `engine/src/database/` (`mod.rs`, `cli.rs`, `tests.rs`). Komut: `runner --db <klasör> list|check|backup <hedef>|restore <yedek> [--force]`.
- Arayüz: Android `DatabaseScreen.java` (Tanılama sayfası → Veritabanı), Windows `windows/desktop/Database.cs` (menü Veritabanı).
- Android runtime'a `php84-pdo`, `pdo_sqlite`, `sqlite3`, `mysqli`, `pdo_mysql` eklendi (`tools/runtime.sh`).
- Yedek tutarlılığı "en iyi çaba": kopya sırasında başlık sayacı/WAL boyutu değişirse yeniden dener, `-journal` varsa reddeder. Tam garanti için PHP'de `VACUUM INTO`.
- Gölkent JSON verileri OTOMATİK TAŞINMADI; ayrı bir iş (bkz. 5).

## 4. Açık kontroller (sahibi, gerçek cihaz)
2026-12-19: Sahibi P1-P4 ve P6'yı "bitti" saydı (sahip kararı, kanıtsız). Aşağıdaki kontroller artık kapı değil, istenirse yapılacak takip işi; ledger'da "kanıtsız" etiketi durur.
- P2.QA 1-11: ekran kilitli 30 dk, uygulamayı kapatma, açılışta başlatma, depolama izni geri alma, uçak modu, eski sürümden güncelleme, Cloudflare Access (onaylı/anonim), origin'e LAN'dan erişim, tek adres 8080, Windows tepsi/oturum açılışı. Liste ledger'daki "P2.QA manual checklist" bölümünde.
- P3: İzleme ekranı Vivo'da ve Windows'ta; ekran kapanınca yoklama durmalı; dışa aktarma dosyasında gizli değer olmamalı.
- P4: Veritabanı ekranı iki platformda (yedekle, geri yükle); disk dolu; eski kurulumdan güncelleme + geri alma; sunucu çalışırken geri yükleme davranışı; gerçek MySQL/MariaDB sunucusu (sürücüler var, denenmedi).
- Kimse bu maddeleri kanıtsız "geçti" yapmasın; ledger'a tarihli kanıtla yazılır.

## 5. Sıradaki işler
1. Kullanıcı açık cihaz kontrollerini yapınca sonuçları ledger'a işle.
2. İstenirse: en çok yazılan Gölkent JSON dosyasını SQLite'a taşıyan küçük PHP betiği (eski JSON silinmeden yan yana).
3. P5 sonrası: ek site tüneli ve LAN erişimi (şimdilik ek siteler yalnız 127.0.0.1), `sites.tsv`'nin yedek/taşınabilir ayarlara eklenmesi, 2+ sitede RSS/CPU ölçümü, cihazda gerçek ikinci site denemesi.
4. P7 en sonda.

## 6. Nasıl çalışılır
- Klon: `git clone --depth 1 --branch rust-server-advanced https://github.com/topgun1111/android-web-server`; push: `git -c push.negotiate=true push origin rust-server-advanced`.
- Yerel kapı: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` (yerelde `php` + `pdo_sqlite` var, gerçek PHP testleri çalışır).
- Java ve C# yerelde DERLENMEZ (SDK/.NET yok); ilk derleme GitHub Actions'ta. Android emülatör ve Windows duman testleri de yalnız CI'da (`tools/smoke.py`, `tools/rust-windows-smoke.py`).
- CI: `.github/workflows/rust-engine.yml`. `gh` bu oturumlarda GraphQL kullanamaz; `gh run list/view` çalışır, release için `gh api repos/topgun1111/android-web-server/releases/tags/rust-advanced-vX.Y.Z`.
- Release: önce sıradan commit ile CI yeşil olsun, sonra `rust-release-version.txt` artır + `release-notes/advanced/X.Y.Z.md` + ledger satırı ve commit mesajına `[publish advanced]`. Kullanıcı tercihi: her faz bitince release çıkar. Otomatik onay sistemi release push'unu bir kez engelledi; kullanıcı "devam" deyince geçti. Engellenirse kullanıcıdan onay iste, başka yoldan dolanma.
- Yalnız doküman değişikliklerini `[skip ci]` ile gönder.
- Sürüm numaraları 0.2.x; planlı 0.3.0 sıçraması P2 kapısını bekliyor.

## 6b. Çoklu site tasarımı (P5)
- Her site ayrı runner süreci: kendi portu, PHP işçileri, `state/db/run` klasörleri ve oturum klasörü. Port başına tek site; 8080 ve 8090-8099 ana site için ayrılmış.
- `main` eski klasörlerini kullanır, hiçbir komut onun verisine dokunmaz. Yeni siteler `<veri>/sites/<id>/` altında.
- Host'a bağlı site yanlış Host'a 421 verir (IP/localhost serbest). Komutlar: `runner --sites <cfg> init|list|add|edit|enable|disable|remove|paths|port` (`engine/src/sites/`).
- Android'de ek siteler `/tmp/sessions-<id>` kullanır; ortak `/tmp/sessions` sızıntı yapardı. Windows'ta `RWS_SESSION_DIR`.

## 7. Dikkat edilecekler
- Gerçek öğrenci verisi günlüğe, test verisine, ekran görüntüsüne, CI'ya girmez. Test için hep sentetik veri.
- Stable'ın paket kimliğine, imzasına ve etiketlerine dokunma. Advanced imza zincirini koru.
- Windows'ta SQLite/PHP yolu `\\?\` önekli (kanonik) olmasın; RWS_DB_DIR olduğu gibi bırakılır.
- Windows'ta `rename` var olan dosyanın üstüne yazmaz; restore bunu önceden siler.
- Windows php-cgi OPcache: her işçiye benzersiz `opcache.cache_id` (0.2.5 çökmesi buydu).
- php-fpm `setsid()` yapar; durdururken PID dosyasıyla grup öldürülür.
- Gizli bilgi (anahtar, token, parola) commit edilmez.
- Kullanıcı Türkçe konuşur, kısa ve doğrudan düzeltme sever; arayüz metinleri ve yorumlar Türkçe.
