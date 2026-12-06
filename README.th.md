# DroidBox

[English](README.md) | ภาษาไทย

<img src="assets/droidbox.png" width="96" align="right" alt="DroidBox icon">

Android บน PC แบบหน้าต่างเดียวเหมือน BlueStacks เขียนด้วย Rust (egui)
ใช้ Android Emulator ตัวจริงของ Google รันเบื้องหลัง แล้ว DroidBox วาดหน้าจอเอง ไม่มีโฆษณา

## ติดตั้ง
1. ดาวน์โหลด `DroidBox-Setup-x.y.z.exe` จากหน้า [Releases](../../releases)
2. เปิดไฟล์แล้วกด **ติดตั้ง** (ไม่ต้องใช้สิทธิ์ Administrator)
   - ติดตั้งที่ `%LOCALAPPDATA%\Programs\DroidBox` สร้าง shortcut บน Desktop และ Start Menu
   - ถ้าเครื่องยังไม่มี Android Emulator ตัวติดตั้งจะเปิดหน้าต่างติดตั้งให้ (ดาวน์โหลดประมาณ 3 GB, ต้องมี [Java 17](https://adoptium.net/temurin/releases/?version=17))
3. ถอนการติดตั้งได้จาก Settings > Apps > Installed apps > DroidBox

สิ่งที่ต้องมี: Windows 10/11 64-bit, เปิด Virtualization ใน BIOS และเปิด Windows Hypervisor Platform

## ทำอะไรได้
- หน้าต่างเดียว: แถบบน (ย้อนกลับ / หน้าหลัก / แอปล่าสุด, ซ่อน / ขยาย / ปิด) และแถบควบคุมด้านขวา
- เปิดโปรแกรมแล้วเข้า Android เลย, กดเปิดซ้ำจะเรียกหน้าต่างเดิมขึ้นมา
- เต็มจอ: ปุ่มขวาบนสุด หรือกด **F11** — ภาพ Android ขยายเต็มพื้นที่หน้าต่าง
- หมุนจอแนวตั้ง/แนวนอน (แนวตั้งจะมีขอบดำซ้ายขวา) แอปที่บังคับแนวจอเองก็หมุนตามให้
- ลื่นสูงสุด 60 fps (ดูตัวเลข fps ที่แถบบนตอนจอขยับ)
- พิมพ์ด้วยคีย์บอร์ดคอมได้เลย ทุกภาษารวมถึงภาษาไทย ตัวอักษรขึ้นทันที ผ่านคีย์บอร์ด Android ของ DroidBox เอง
  (ติดตั้งและเลือกให้อัตโนมัติตอนเปิดเครื่อง ไม่มีคีย์บอร์ดบนจอมาบัง ถ้าเปลี่ยนไปใช้คีย์บอร์ดอื่นใน Android จะกลับไปพิมพ์ผ่าน clipboard แทน)
- Ctrl+V วางข้อความจากคอมเข้า Android, Ctrl+C คัดลอกจาก Android กลับมาที่คอม
- เมาส์ = นิ้วแตะ ลากได้ เลื่อนด้วยลูกกลิ้ง
- ติดตั้ง APK (ปุ่มหรือลากไฟล์มาวาง), เปิด Play Store, รายการแอป (เปิด/ถอน), ถ่ายภาพหน้าจอ (Pictures\DroidBox), ปรับเสียง
- ต่อกับ emulator ที่เปิดจากที่อื่นอยู่แล้วได้ (อ่าน token จาก discovery file ของ emulator)
- ปิดหน้าต่าง = ปิดเครื่อง Android (Quick Boot จำสถานะไว้ เปิดครั้งหน้าเร็ว)

## Build เอง
ต้องมี [Rust](https://rustup.rs) (MSVC หรือ GNU toolchain)

```powershell
# Android SDK + สร้างเครื่อง "DroidBox" (ต้องมี Java 17) ปรับสเปกได้ เช่น -RamMB 6144 -Cores 6
powershell -ExecutionPolicy Bypass -File .\setup-android.ps1

# โปรแกรมอย่างเดียว -> target\release\droidbox.exe
cargo build --release

# คีย์บอร์ด Android (ทำเฉพาะตอนแก้โค้ดใน ime\) -> assets\droidbox-ime.apk
# ต้องมี JDK 17 และใน SDK: sdkmanager "build-tools;35.0.0" "platforms;android-35"
powershell -ExecutionPolicy Bypass -File .\ime\build-apk.ps1

# ตัวติดตั้ง -> dist\DroidBox-Setup-<version>.exe
powershell -ExecutionPolicy Bypass -File .\build-installer.ps1
```

ถ้าใช้ GNU toolchain ต้องมี `windres` / `dlltool` (MinGW) อยู่ใน PATH
ถ้าโฟลเดอร์โปรเจกต์ลึกมากจน MinGW เจอปัญหา MAX_PATH ให้ตั้ง `CARGO_TARGET_DIR` เป็น path สั้นๆ ก่อน build

## โครงสร้าง
- `src/main.rs` หน้าต่าง, แถบบน, แถบขวา, แปลงเมาส์/คีย์บอร์ดเป็น input ของ Android, หมุนจอ
- `src/emu.rs` ต่อ gRPC ของ emulator: สตรีมภาพผ่าน shared memory, ส่ง touch / key / clipboard
- `src/icons.rs` ไอคอนวาดเอง
- `src/sdk.rs` หา SDK, สั่ง `adb` / `emulator`
- `src/ime.rs` ส่งข้อความที่พิมพ์ไปยังคีย์บอร์ด DroidBox ใน Android (ผ่าน `adb forward`)
- `ime/` คีย์บอร์ด Android (InputMethodService, Java) build โดยไม่ใช้ Gradle ด้วย `build-apk.ps1` แก้โค้ดแล้วเพิ่ม `-VersionCode` ให้ตรงกับ `VERSION` ใน `src/ime.rs`
- `installer/` ตัวติดตั้ง (Rust + egui) ที่มี droidbox.exe ต่อท้ายไฟล์ ใช้เป็นตัวถอนการติดตั้งด้วย
- `assets/` ไอคอนแอป (`make-icon.ps1` สร้าง `droidbox.ico` / `droidbox.png`)
- `proto/emulator_controller.proto` API ของ emulator (คัดลอกจาก `emulator\lib` ของ Android SDK)
