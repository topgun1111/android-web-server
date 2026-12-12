# Android Web Server

Telefonda çalışan, site ZIP dosyası aktarabilen ve PHP 8.4 sunan yerel Android uygulaması. Yayımlanan APK ARM64 telefonlar içindir. Test derlemesi x86-64 emülatörleri de destekler. Varsayılan adres `http://127.0.0.1:8080`.

1. Site ZIP dosyasını aktarın.
2. Başlat’a dokunup siteyi tarayıcıda açın.
3. Uygulama güncellemeleri için Güncelle’ye dokunun.

Site dosyaları uygulamanın özel alanında kalır. Yeniden içe aktarım mevcut `data/`, `disiplin/data/` ve sohbet kayıtlarını korur. Sunucu sadece cihazın geri döngü adresini dinler. İnternet erişimi için ayrıca bir tünel ve erişim yapılandırması gerekir.

Kararlı sürümler aynı Android anahtarıyla imzalanır. Güncelleyici kaynak APK eşleştiğinde önce kısmi paketi kullanır. Aksi halde tam APK’yi indirir. Her iki yol da hedef APK’nin SHA-256 değerini doğrular ve Android yükleyicisini açar.

## Derleme

JDK 17, Gradle 8.11.1, Android SDK 35 ve Docker gerekir. `bash tools/runtime.sh` çalıştırın, ardından `gradle assembleDebug` çalıştırın. Derleme çalışma zamanı, Alpine Linux 3.24 PHP 8.4 paketlerini ve Homedroid 1.2.2 Android sürümünden PRoot ikililerini kullanır. PRoot kaynakları ve derleme yamaları [ilgili Homedroid sürümündedir](https://github.com/sudiptacmd/homedroid/tree/v1.2.2/native). Paket lisans bilgileri Alpine paket veritabanında bulunur.
