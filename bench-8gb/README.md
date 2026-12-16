# วัด WinRust Search บน Windows x64

เทียบกับ WinRust v0.8.3 ที่ 544e8c9194aee47f280dd52441d1fbc4d0aa9f1e ต้องมี Git, Python 3 และ Rust 2024 พร้อมตัวลิงก์ของ Windows สคริปต์ใช้ git show อ่านรุ่นต้นฉบับและใช้ไฟล์ในโฟลเดอร์นี้เป็นรุ่นแก้ จึงต้องเก็บประวัติ commit ข้างต้นไว้

เปิด PowerShell ที่โฟลเดอร์ WinRust-8GB แล้วรัน

```powershell
$env:BENCH_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
$env:RUSTFLAGS = '-C debuginfo=0 -C link-self-contained=yes'
$env:CARGO_BUILD_JOBS = '1'
$env:Path = "$(rustc +stable-x86_64-pc-windows-gnu --print sysroot)\lib\rustlib\x86_64-pc-windows-gnu\bin;$env:Path"
python -X utf8 bench-8gb/run.py ..\bench-repeat
```

ถ้าใช้ MSVC พร้อม Visual Studio Build Tools ให้เปิด PowerShell ใหม่แล้วรันบรรทัด python อย่างเดียว เลือกโฟลเดอร์ผลลัพธ์ใหม่ในแต่ละรอบเพราะชื่อไฟล์ CSV จะซ้ำกัน

- โปรแกรมสร้าง crate แยกที่ bench-build โดยดึงโค้ด Index และ query จากทั้งสองรุ่น รวมถึง candidates และกฎเลือกจำนวนเธรดจากรุ่นแก้ ปรับการมองเห็นฟังก์ชันเพื่อให้เรียกเปรียบเทียบได้
- สร้างชื่อจำลอง 300,000 ชื่อบน RAM โดยใช้เลขลำดับเดียวกันทั้งสองรุ่น ตรวจว่าจำนวนผลและรายการที่ส่งกลับตรงกันทุกโหมดก่อนวัด
- timing.csv มาจาก release ที่ไม่มีตัววัดการจองหน่วยความจำ หมุนลำดับ 4 โหมด 12 รอบ รอบละ 12 ครั้งต่อโหมด ยกเว้นคำไทยใช้ 32 ครั้งเพื่อลดผลของความละเอียดตัวจับเวลา CPU
- heap.csv มาจาก release อีกชุดที่นับไบต์ที่ขอผ่าน Rust global allocator นับตั้งแต่หลังสร้างดัชนีและอุ่นเครื่อง 3 รอบต่อโหมด ไม่รวม stack, ระบบปฏิบัติการ, หน่วยความจำที่จองก่อนเริ่ม และค่าใช้จ่ายภายใน allocator
- summary.csv สรุปค่ามัธยฐานของเวลาเฉลี่ยต่อครั้งในแต่ละรอบ เวลา CPU เฉลี่ยจาก GetProcessTimes และมัธยฐานของยอดใช้ heap เพิ่มสูงสุด
- typing.csv จำลองเวลาพิมพ์ rustcode จากค่าที่อ่านในซอร์ส ไม่ได้ส่งคีย์ให้หน้าต่างจริง

ตรวจโปรแกรมทั้งสองตัวและ Topbar โดยไม่ติดตั้ง

```powershell
Set-Location plugins/rust-search
cargo +stable-x86_64-pc-windows-gnu test --locked -j 1 --bins -- --test-threads=1 --nocapture
cargo +stable-x86_64-pc-windows-gnu build --locked -j 1 --bins
Set-Location ../topbar
cargo +stable-x86_64-pc-windows-gnu check --locked -j 1 --bins
```

ถ้านำรุ่นนี้ไปเปิดใช้งานในอนาคต Launcher จะเขียนบันทึกลง %LOCALAPPDATA%\WinRust\resource-spikes.log เฉพาะเมื่อ CPU หรือ RAM ถึง 90% ตั้งตัวแปร WINRUST_NO_MONITOR ก่อนเปิด Launcher เพื่อปิดการเก็บบันทึก
