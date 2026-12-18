# Rust Web Server Advanced

Telefonda çalışan, site ZIP dosyası aktarabilen ve PHP 8.4 sunan yerel Android uygulaması. Yayımlanan APK ARM64 telefonlar içindir. Test derlemesi x86-64 emülatörleri de destekler. Varsayılan adres `http://127.0.0.1:8090`.

1. Site ZIP dosyasını aktarın.
2. Başlat’a dokunup siteyi tarayıcıda açın.
3. Uygulama güncellemeleri için Güncelle’ye dokunun.

Site dosyaları uygulamanın özel alanında kalır. Yeniden içe aktarım mevcut `data/`, `disiplin/data/` ve sohbet kayıtlarını korur. Sunucu sadece cihazın geri döngü adresini dinler. İnternet erişimi için ayrıca bir tünel ve erişim yapılandırması gerekir.

Kararlı sürümler aynı Android anahtarıyla imzalanır. Güncelleyici kaynak APK eşleştiğinde önce kısmi paketi kullanır. Aksi halde tam APK’yi indirir. Her iki yol da hedef APK’nin SHA-256 değerini doğrular ve Android yükleyicisini açar.

Kısmi paket biçimi (AWS1) eski sürümlerle uyumludur. CI yeniden oluşturulan APK'yi orijinaliyle bayt düzeyinde karşılaştırır; %15'ten az tasarruf varsa yalnız tam APK yayımlanır. PHP rootfs arşivi her derlemede güncel bağımlılıklarla hazırlanır; doğrulanmış önceki aynı sürüm kanalındaki APK'nin rootfs içeriği yeni çalışma zamanı ile eşleşirse eski arşivin baytları yeniden kullanılır. Yapı günlüğü zaman damgası dışındaki çalışma zamanı değişiklikleri korunur. Değişen ZIP bileşenlerinde daha küçük bayt blokları da eşleştirilir. ARM64 yayın APK'sında kullanılmayan x86-64 çalışma zamanı bulunmaz. PHP/Cloudflare paketleri değiştiğinde kısmi paket büyüyebilir; tam APK seçeneği korunur.

Sunucu PHP işçilerini ayrı bir işlem grubunda çalıştırır; durdurma işlemi tüm grubu sonlandırır. Emülatör testi eski dinleyicinin kapandığını doğrulamadan yeniden başlatmaz.

## Arka planda çalışma

Uygulamadaki **Arka planda çalışma** ekranı Android pil optimizasyonu durumunu ve ayar kısayollarını gösterir. Vivo / OriginOS arka plan izni ayrı olabilir. Sunucu açıkken **Bağlantıyı test et** seçeneği TCP, PHP ve portal HTTP yanıtlarını ayrı ölçer. Sonuçlar **Tanılama → Kopyala** ile alınabilir.

## Site yedeği

Önce sunucuyu durdur. **Site yedeği → ZIP yedeği al** ile siteyi ve kayıtları seçtiğin dosyaya kaydet. ZIP, öğrenci kayıtlarını ve parola özetlerini içerebilir. Açık oturumlar ve QR giriş kodları yedekten çıkarılır. **Geri yükle** mevcut siteyi ZIP'in içeriğiyle değiştirir. **Site ZIP’i aktar** seçeneği mevcut kayıtları koruyan olağan güncelleme içindir.

## HTTPS tüneli

Sunucu yalnızca telefondaki `127.0.0.1` adresinde dinler. İnternet sekmesinde yerleşik named tunnel yönetilir. Yerel sunucu 8090 doluysa farklı port seçebilir; named tunnel ise 8090 gerektirir.

Gölkent için **tüm yollar** (veli sayfaları, statik dosyalar ve yönetim dahil) kimlik doğrulamasının arkasında olmalıdır. Gerçek verileri yayımlamadan önce [Cloudflare Access](https://developers.cloudflare.com/cloudflare-one/access-controls/) üzerinde yalnızca onaylı e-posta adreslerine izin verilmeli, bypass politikası kullanılmamalı ve [tünel tarafında JWT doğrulaması](https://developers.cloudflare.com/tunnel/reference/origin-parameters/) etkinleştirilmelidir. Kimlik doğrulamasız ve geçersiz JWT isteklerinin reddedildiği test edilmeden siteyi internete açma.

APK resmi cloudflared 2026.12.0 Linux ikilisini SHA-256 doğrulamasıyla içerir. Uygulamada Sunucu, İnternet, Site ve Sürüm sekmeleri vardır. İnternet varsayılan olarak kapalıdır.

1. Cloudflare panelinde remotely managed (named) tunnel oluştur, bir HTTPS hostname tanımla ve hedefi `http://127.0.0.1:8090` yap. Gerçek öğrenci verileri için önce Access politikası uygula.
2. Yerel sunucuyu başlat. İnternet → Tünel ayarları bölümünde HTTPS adresini ve connector tokenini kaydet. Tokeni kimseyle paylaşma.
3. İnterneti aç seçeneğine dokun. Bağlantı durumu cloudflared yerel /ready kontrolüyle gösterilir; hostname yönlendirmesini ayrıca tarayıcıyla doğrula.
4. İnterneti kapat veya yerel sunucuyu durdur. Tünel de kapanır. Otomatik yeniden bağlanma açıksa istemci bağlantı kaybından sonra yeniden dener. Uygulama otomatik olarak internet erişimi başlatmaz.

**Uyumluluğu test et** yalnızca `cloudflared --version` çalıştırır. Emülatör testi gerçek tünel tokeni kullanmaz. Canlı bağlantı, ağ değişimi ve Cloudflare Access yapılandırması gerçek cihazda ayrıca doğrulanmalıdır.

## Derleme

JDK 17, Gradle 8.11.1, Android SDK 35 ve Docker gerekir. `bash tools/runtime.sh` çalıştırın, ardından `gradle assembleDebug` çalıştırın. Derleme çalışma zamanı, Alpine Linux 3.24 PHP 8.4 paketlerini ve Homedroid 1.2.2 Android sürümünden PRoot ikililerini kullanır. PRoot kaynakları ve derleme yamaları [ilgili Homedroid sürümündedir](https://github.com/sudiptacmd/homedroid/tree/v1.2.2/native). Paket lisans bilgileri Alpine paket veritabanında bulunur.

## Geliştirme dalları

- `rust-engine` Windows ve Android için mevcut Rust motoru ve kararlı sürüm geliştirme dalıdır.
- `rust-server-advanced` üretim düzeyinde ortak Rust HTTP motoru için ayrı geliştirme dalıdır. [Rust Server Advanced denetim ve geliştirme planı](docs/RUST_SERVER_ADVANCED_AUDIT.md). Bağımsız Advanced paketi CI derleme/test ve yayın sürecine sahiptir; mevcut Rust sürüm kanalına dokunmaz.
- Eski Android uygulamasıyla birlikte çalışma testi sabit commit (1639de30) ile korunur; ayrı `legacy` geliştirme dalı kullanılmaz.

### Windows arayüzü ve komut satırı

Taşınabilir Windows paketini açıp **Rust Web Server Advanced.exe** dosyasını çalıştırın.
Site klasörünü ve portu seçip sunucuyu başlatabilir, hazır olduğunda tarayıcıda açabilirsiniz.
Grafik arayüz WinForms ile, sunucu motoru Rust ile çalışır.

Komut satırından kaynak kodla çalıştırmak için Rust (Cargo) ve Windows için PHP 8.4 CLI kurulu olmalıdır. Prototip, yerel bir
test sitesi ve platforma uygun bir PHP yönlendiricisi alır.

```powershell
cargo run --locked -p web-server-windows -- "C:\php\php.exe" "C:\test-site" "C:\test-router.php" 8090
```

Tarayıcıda `http://127.0.0.1:8090/` adresini açın. Kapatmak için çalıştırdığınız
konsolda Enter'a basın. Windows paketleme ve Gölkent doğrulaması henüz tamamlanmadı.


### Rust geliştirme aşamaları

1. Android'de PHP sürecini ortak Rust motoruyla başlat. Foreground service ve PHP
   işlem grubunun kapatılması Android katmanında kalır. APK testinde gerçek PHP
   oturumu, dinleyicinin kapanması ve Rust sürecinin çalışması kontrol edilir.
2. Windows arayüzü, PHP paketi ve Gölkent uyumlu yönlendirme.
3. Her iki platformda veri taşıma, güncelleme ve kararlı yayın doğrulaması.

Rust dalında Android APK derlemesi için mevcut çalışma zamanına ek olarak
Linux üzerinde NDK 27.2.12479018 ile `bash tools/rust-android.sh` çalıştırın.


### Advanced sürümünü yan yana kullanma

Advanced Android kimliği `dev.localweb.server.rust.advanced`; Legacy `dev.localweb.server` ve normal Rust `dev.localweb.server.rust` paketlerinden bağımsızdır. Windows Advanced ayrı uygulama/kurulum kimliği, program klasörü, kullanıcı ayarları, başlangıç girdisi ve site verisi kullanır. Mor logo Advanced sürümünü ayırt eder. Uygulamalar varsayılan olarak farklı portlarda çalışır (normal 8080, Advanced 8090; kullanılabilir portlar 8090–8099). Cloudflare için Advanced'e ait ayrı hostname/tünel ve 8090 origin kullanın.

Kurulumu mevcut uygulama üzerine yapmayın. Site ve kayıtları taşımak isterseniz ZIP yedeğini Advanced'e geri yükleyin; harici klasör seçiyorsanız aynı klasörü iki uygulamanın eşzamanlı olarak değiştirmesine izin vermeyin. Her iki sürümün aynı hostname veya portu paylaşması desteklenmez; ayrı browser profili/hostnames kullanmak oturum çakışmasını önler.

Advanced güncelleyicisi yalnızca `rust-advanced-vX.Y.Z` sürümlerini kullanır. İlk yayın 0.1.0'dır. Android kısmi paketler sadece önceki Advanced APK'lerinden oluşturulur; Windows kısmi kurulum mevcut Advanced kurulumunda doğrulanmış çalışma zamanını kullanır.

Advanced dalından sürüm yayımlamak için `rust-release-version.txt` dosyasındaki Advanced sürümünü artırın ve `[publish advanced]` içeren bir commit gönderin. Testler geçince GitHub Releases taslağı yayımlanır. Stable sürüm ve etiketleri bu süreçten etkilenmez.

### Windows site yönetimi

Site menüsünden bir ZIP aktarabilir, yedek alabilir veya yedeği geri yükleyebilirsiniz.
ZIP'in kökünde veya içindeki tek üst klasörde `index.php`, `portal.php` veya `index.html` olmalıdır. Normal aktarım
mevcut kayıt klasörlerini korur. Tanılama menüsü olayları kopyalamayı ve PHP bağlantısını
sınamayı sağlar. Site ve port ayarları kullanıcı hesabında saklanır.

Ağ ve çalışma menüsünden isteğe bağlı yerel ağ erişimi, sistem tepsisi ve Windows
oturum açılışında başlatma ayarlanabilir. Uzak yönetimli Cloudflare tüneli için
paketteki `cloudflared.exe` dosyasını kullanın ve Cloudflare'de belirlenen HTTPS adresi ile
tünel anahtarını girin. Anahtar oturum boyunca çalıştırıcıya aktarılır, diske yazılmaz.
Sürüm menüsü GitHub'dan güncelleme arar, kurulum dosyasının SHA-256 değerini kontrol eder
ve kullanıcı onayından sonra kurulum sihirbazını açar.


### GitHub’dan site güncellemesi

Rust Android ve Windows uygulamalarında **Site → GitHub’dan siteyi çek** seçeneği
vardır. Sunucuyu durdurun, `kullanıcı/depo` biçiminde adı veya GitHub bağlantısını
girin. Dal veya etiket boş bırakılırsa deponun varsayılan dalı kullanılır.
Özel depolar için sadece ilgili depoda **Contents: Read** izni olan bir GitHub
tokeni girin. Token yalnızca o indirme için kullanılır ve kaydedilmez.

İndirilen ZIP mevcut site aktarımından geçer. `data/`, `disiplin/data/` ve
`chat/msgs.json` yerel kayıtları korunur. Windows'ta güncellenmiş kopya yönetilen
site klasörüne alınır. Bu işlem elle başlatılır ve cihazlar arasında veri eşitlemez.


### FTP klasörü veya dosyası alma

Android ve Windows'ta **Site → FTP’den site al** ile hosting panelindeki FTP
sunucusunu, portu ve FTP hesap bilgilerini girin. Varsayılan açık TLS seçeneği
sertifika doğrulaması yapar. Sunucuyu durdurup listeden dosya veya klasör seçin.
Tek bir klasörü açabilir ya da birden fazla öğeyi işaretleyebilirsiniz.
Klasörler alt dosyalarıyla birlikte alınır. FTP sunucusuna yazılmaz.

**ZIP oluştur** arşivi cihazda oluşturur. Android'de kaydetme hedefi seçilir
ve son tamamlanan ZIP sonradan yeniden dışa aktarılabilir. **Yerel siteye
kopyala** aynı adlı dosyaları günceller ve diğer yerel dosyaları korur.
Tek bir klasör kopyalandığında içeriği site köküne yerleşir.

Geçici FTP dosyaları cihazda tutulur. Aktarım kesilirse aynı sunucu, klasör
ve seçimi kullanarak yeniden deneyin. Sunucu REST desteği ve dosya bilgileri
elveriyorsa yarım dosya kaldığı yerden alınır. Sayfalar FTP listesiyle
yeniden karşılaştırılır. Yerel site geçici klasörde hazırlanıp tamamlanınca
yerine alınır; ZIP tamamlanıp doğrulanınca hedefe taşınır.

### Ayarları içe ve dışa aktarma

Android'de Site sekmesindeki **Ayarları dışa aktar** / **Ayarları içe aktar**, Windows'ta Ayarlar menüsündeki aynı seçenekler ile parola korumalı, şifreli bir ayar yedeği kullanılır. Aynı işletim sistemindeki normal ve Advanced sürümler arasında taşınabilir. Kaydedilmiş FTP bağlantı bilgileri ve parolası, Cloudflare alan adı/adresi ve tünel tokeni, GitHub depo/dal tercihleri, site konumu ve işletim sistemine özgü desteklenen uygulama tercihleri yedeklenir. GitHub tokeni uygulama tarafından kalıcı olarak kaydedilmediğinden yedekte bulunmaz.

Yedek oluştururken güçlü, ayrı bir parola belirleyin. Bu parola olmadan ayarlar geri yüklenemez. Yedek herhangi bir yerde düz metin kimlik bilgileri olarak saklanmaz. İçe aktarma mevcut ayarları hedef cihazın kendi güvenli depolamasına kaydeder; işletim sistemine bağlı kimlik bilgisi şifreleme anahtarlarını taşımaz. İçe aktarmadan önce sunucuyu, tünelleri ve eşitleme işlemlerini durdurun. Hedefteki port ve site dizini uyumluluğunu kontrol edin. Aynı Cloudflare tünelini iki sürümde eşzamanlı çalıştırmak trafiği yanlış sunucuya yönlendirebilir. Yedek yükleme işlemi sunucuyu veya tüneli kendiliğinden başlatmaz.

Web sitesi dosyaları ve veritabanları için ayrıca ZIP yedeği kullanın. Geçici önbellekler, oturumlar ve çalışma durumları ayar yedeğinin parçası değildir.
