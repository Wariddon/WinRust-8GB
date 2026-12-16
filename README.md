# WinRust 8GB

**Original project · [WinRust](https://github.com/Lemxy/WinRust) by [Lemxy](https://github.com/Lemxy) and the [WinRust contributors](CONTRIBUTORS.md).**

[Wariddon](https://github.com/Wariddon) adapted [WinRust v0.8.3](https://github.com/Lemxy/WinRust/tree/544e8c9194aee47f280dd52441d1fbc4d0aa9f1e) to reduce file search overhead on Windows PCs with 8 GB of RAM. This independently maintained version preserves the original Git history, licenses and [upstream README](README.upstream.md).

ขอบคุณ **Lemxy และผู้ร่วมพัฒนา WinRust** ที่เปิดซอร์สให้เรานำมาต่อยอด รุ่นนี้ปรับการค้นหาไฟล์และเพิ่มเครื่องมือตรวจโหลด โดยใช้โค้ด WinRust v0.8.3 เป็นฐาน

> รีโปนี้มีซอร์สโค้ดสำหรับทดสอบ ลิงก์ดาวน์โหลดในคู่มือต้นฉบับจะพาไปยังรุ่นของ Lemxy ซึ่งยังไม่มีการปรับแต่งในรีโปนี้

## สิ่งที่ปรับในรุ่น 8GB

| ส่วนที่ปรับ | การทำงาน |
| --- | --- |
| [เธรดค้นหา](plugins/rust-search/src/budget.rs) | ใช้เธรดซ้ำและจำกัดงานค้นหาต่อไดรฟ์สูงสุด 4 เธรด เมื่อ CPU ถึง 75% หรือ RAM ถึง 85% ลดเหลือไม่เกิน 2 เธรด เมื่อ CPU ถึง 90% หรือ RAM ถึง 93% เหลือ 1 เธรด |
| [การรอหลังพิมพ์](common/src/search.rs) | Alt+Space และการค้นหาไฟล์ .exe ใน Start รอ 200 ms หลังหยุดพิมพ์ เพื่อลดการค้นหาซ้ำ |
| [การจัดอันดับ](plugins/rust-search/src/candidates.rs) | นับทุกผลที่ตรง เก็บเฉพาะ 1,000 อันดับแรกต่อส่วน แล้วรวมและจัดอันดับเพื่อแสดงสูงสุด 100 รายการ |
| [งานเบื้องหลัง](plugins/rust-search/src/main.rs) | ลดระดับความสำคัญของเธรดสร้าง อัปเดต และบันทึกดัชนีเมื่อโหลดสูง แล้วคืนค่าเดิมเมื่อจบงาน |
| [บันทึกการใช้ทรัพยากร](plugins/rust-search/src/monitor.rs) | Launcher ตรวจ CPU และ RAM ทุกวินาที เมื่อค่าใดค่าหนึ่งถึง 90% จะบันทึกได้สูงสุดหนึ่งครั้งต่อนาที |

บันทึกอยู่ในเครื่องที่ `%LOCALAPPDATA%\WinRust\resource-spikes.log` เก็บชื่อโปรแกรมสูงสุด 3 อันดับแยกตามการใช้ CPU ในวินาทีถัดไปและปริมาณหน่วยความจำแบบ private commit เมื่อไฟล์ครบ 256 KiB จะเก็บไฟล์เก่าไว้หนึ่งชุด หากต้องการปิด ให้ตั้งตัวแปรสภาพแวดล้อม `WINRUST_NO_MONITOR` ก่อนเปิด Launcher

## ผลทดสอบการค้นหา

เปรียบเทียบกับ v0.8.3 บน Windows 11 x64, Core i7-1165G7, RAM 8 GB ใช้ดัชนีจำลอง 300,000 ชื่อและวัดเวลาหลังอุ่นเครื่อง ตัวเลขด้านล่างเป็นเวลาค้นหาในหน่วยมิลลิวินาที ไม่รวมเวลารอหลังพิมพ์และการแสดงผล

| คำค้น | จำนวนที่พบ | ต้นฉบับ 8 เธรด | รุ่นนี้ 4 เธรด |
| --- | ---: | ---: | ---: |
| `report` | 300,000 | 13.172 | 3.330 |
| `299999` | 1 | 1.952 | 2.300 |
| `ไทย` | 300 | 9.535 | 0.493 |
| `missing` | 0 | 1.818 | 2.203 |

เมื่อค้นหา `report` ยอดการใช้ heap ชั่วคราวลดจาก 11.87 MiB เหลือประมาณ 80 KiB ผลนี้วัดเฉพาะพื้นที่ที่เพิ่มระหว่างค้นหา คำที่พบไฟล์เดียวหรือหาไม่พบใช้เวลานานขึ้นเล็กน้อย ยังไม่ได้วัดผลกระทบต่อการเปิดแอปหรือ RAM รวมทั้งเครื่อง

[วิธีทดสอบซ้ำ](bench-8gb/README.md) · [ผลครบทุกระดับโหลด](bench-8gb/summary.csv) · [คู่มือต้นฉบับ](README.upstream.md)

## License and attribution

Copyright (c) 2026 Lemxy. WinRust is available under the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option. This adaptation retains both licenses.
