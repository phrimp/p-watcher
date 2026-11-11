# understand eval: claude-haiku-5-5 · effort low · understand/2

Run 2026-11-11 09:16 UTC · settings 19fd1ce1 · confidence threshold 0.2
335 golden items (30 private, 0 checked by a person)

| Measure | Result |
|---|---|
| Category, every item | 76.7% (257/335) |
| Category, items about the city | 86.0% (80/93) |
| Category, items a person checked | – (0) |
| Category, answers at or above the threshold | 76.7% (257/335) |
| Status (answers) | 72.5% (243/335) |
| needs_location (answers) | 94.9% (318/335) |
| Place precision (answer places in the label) | 52.8% (143/271) |
| Place recall (label places in the answer) | 95.2% (140/147) |
| Outcomes | ok 335 |
| Cost | US$0.0384 (US$0.000115 an item) |
| Latency per item | p50 1361 ms, p95 1990 ms (126 s in all) |

## Accuracy by confidence

| Confidence | Category right |
|---|---|
| below 0.5 | 47.1% (8/17) |
| 0.9–1.0 | 91.4% (32/35) |
| 0.8–0.9 | 91.0% (152/167) |
| 0.7–0.8 | 0.0% (0/3) |
| 0.5–0.7 | 57.5% (65/113) |

## Categories (label → answer)

- community → community 19, incident 1, notice 1, other 7
- incident → incident 30, other 4, traffic 9, weather 1
- infrastructure → infrastructure 35, other 5, traffic 1
- notice → incident 1, infrastructure 4, notice 8, other 12, traffic 1
- other → community 11, incident 5, infrastructure 3, notice 7, other 135, traffic 1, utilities 2
- traffic → traffic 20
- utilities → other 1, utilities 3, weather 1
- weather → weather 7

## Disagreements on the category (78)

| Item | Label | Answer | Confidence |
|---|---|---|---|
| 🚨 Đối với những vụ bạo lực học đường có dấu hiệu tội phạm, PHẢI chuyển cơ quan có thẩm quyền xử lý, tuyệt đối không được | other | notice | 0.60 |
| ⛽🛢️ Giá xăng và dầu diesel vừa đồng loạt giảm mạnh! | other | utilities | 0.60 |
| Thông tin Chính phủ đã phát trực tiếp. 🔴TRỰC TIẾP: Gala nghệ thuật tổng kết và trao giải Cuộc thi sáng tạo Video/clip "T | other | community | 0.60 |
| Cả một cánh đồng dứa mọc lên giữa dải phân cách và hành lang giao thông của 1 tuyến đại lộ hàng nghìn tỷ. Vụ việc hy hữu | notice | infrastructure | 0.40 |
| Xe tải tông liên tiếp hai xe máy, 2 người thiệt mạng, 1 người nguy kịch | incident | traffic | 0.60 |
| Chỉ cần mở tài khoản ngân hàng là có tiền công, hoa hồng? Đằng sau lời mời hấp dẫn có thể là thủ đoạn thu gom tài khoản  | other | notice | 0.50 |
| 🌸 Tặng các bạn chút rực rỡ đầu ngày! ❤️ | other | community | 0.60 |
| Trộm đồng hồ gần 8 tỷ đồng… rồi gửi trả kèm thư xin lỗi viết tay | other | incident | 0.60 |
| Trốn tránh phạt nguội, người vi phạm có thể chịu nhiều chế tài | other | notice | 0.60 |
| Xe bồn chở xăng bốc cháy trên cao tốc Đà Nẵng – Quảng Ngãi | incident | traffic | 0.90 |
| PHÓNG SỰ ẢNH: Lan tỏa yêu thương, bền bỉ phụng sự | other | community | 0.60 |
| Sát cánh với công nhân - lao động | other | community | 0.60 |
| Kết nối, lan tỏa yêu thương | other | community | 0.60 |
| Mời độc giả đón đọc Mega story "ĐIỀU CÒN LẠI - 51 năm Báo Người Lao Động" | other | community | 0.80 |
| Xe buýt 2 tầng màu hồng sắp lăn bánh ở TP HCM | notice | traffic | 0.60 |
| Chủ tịch UBND tỉnh Tây Ninh chỉ đạo kiểm tra vụ tượng "Nữ thần khai phóng" | notice | other | 0.60 |
| Từ ngày 1-7: Nhiều chính sách mới mang tính đột phá | other | notice | 0.55 |
| TPHCM 50 năm rạng rỡ tên vàng | other | community | 0.60 |
| Xử lý vi phạm công trình tượng “Nữ thần khai phóng” | notice | other | 0.40 |
| Khánh Hòa bắt đối tượng giết người sau gần 7 năm truy nã | other | incident | 0.70 |
| Đột kích nhiều kho hàng ở biên giới Việt - Lào, thu giữ 30 tấn pháo lậu | other | incident | 0.60 |
| Cần Thơ: Ẩu đả trong quán karaoke, 1 người tử vong | incident | other | 0.90 |
| Thanh niên vi phạm nồng độ cồn còn dùng dao đâm CSGT | incident | traffic | 0.60 |
| Thủy điện miền Trung &#039;kh&aacute;t nước&#039; giữa m&ugrave;a mưa | utilities | weather | 0.50 |
| 246 căn hộ ở Kim Văn - Kim Lũ thuộc diện di d&acirc;n, ph&aacute; dỡ | notice | infrastructure | 0.60 |
| Khẩn trương khắc phục hậu quả, điều tra nguy&ecirc;n nh&acirc;n vụ ch&aacute;y tại Trường THCS Kim Li&ecirc;n | notice | other | 0.40 |
| Đ&agrave; Nẵng t&igrave;m c&aacute;ch giữ nước tại 5 hồ thủy điện lớn trước nguy cơ El Nino | utilities | other | 0.60 |
| Diện mạo tuyến đường mang t&ecirc;n cố B&iacute; thư Th&agrave;nh ủy Đ&agrave; Nẵng Nguyễn B&aacute; Thanh | infrastructure | other | 0.60 |
| Khởi tố nữ t&agrave;i xế l&aacute;i VF3 ch&egrave;n &eacute;p, t&ocirc;ng v&agrave;o thai phụ đi xe m&aacute;y điện | incident | traffic | 0.85 |
| Khu kinh tế Dung Quất cần th&ecirc;m hơn 8.800 l&ocirc; đất t&aacute;i định cư | other | infrastructure | 0.80 |
| TP.HCM s&aacute;p nhập Trung t&acirc;m y tế khu vực Ph&uacute; Mỹ v&agrave;o Bệnh viện Nh&acirc;n d&acirc;n Gia Định | notice | other | 0.60 |
| Chủ b&aacute;nh m&igrave; B&agrave; Được bị phạt hơn 85 triệu đồng, đ&igrave;nh chỉ hoạt động 4 th&aacute;ng | incident | other | 0.40 |
| Qu&acirc;n khu 7 quy tập 1.795 h&agrave;i cốt liệt sĩ, vượt chỉ ti&ecirc;u Chiến dịch 500 ng&agrave;y đ&ecirc;m | community | other | 0.80 |
| TP.HCM mở 2 cổng trực tuyến cập nhật ưu đ&atilde;i mua sắm, vui chơi dịp cuối năm | community | other | 0.60 |
| Dự tính 2027 di dời dân khỏi chung cư Kim Văn - Kim Lũ, xử nghiêm sai phạm xây dựng | notice | other | 0.80 |
| Gần 3.000 học sinh THCS Kim Liên chuyển sang học online sau vụ cháy trường | notice | incident | 0.80 |
| TP.HCM dự kiến hỗ trợ 1 tỉ đến 6 tỉ đồng để người dân tự lo tái định cư | other | infrastructure | 0.60 |
| Thủ tướng chỉ đạo khẩn trương điều tra vụ cháy làm 1 người chết ở Trường THCS Kim Liên | notice | other | 0.80 |
| Kế hoạch tìm kiếm hài cốt liệt sĩ ở công viên Lê Thị Riêng giai đoạn 2 | notice | infrastructure | 0.60 |
| TP.HCM: Sáp nhập Trung tâm Y tế khu vực Phú Mỹ vào Bệnh viện Nhân dân Gia Định | notice | other | 0.60 |
| Mở rộng tìm kiếm sang vườn bạch đàn, liên tục tìm thấy nhiều hài cốt ở công viên Lê Thị Riêng | community | other | 0.60 |
| Sớm đưa vào hoạt động Bệnh viện Chấn thương chỉnh hình Trung ương Cần Thơ | infrastructure | other | 0.60 |
| Chủ tịch Hà Nội chỉ đạo điều tra vụ cháy tại Trường THCS Kim Liên khiến 1 người tử vong | notice | other | 0.60 |
| Bị tạm dừng thu phí hai trạm BOT, Cienco 4 sửa chữa quốc lộ 1 đoạn qua Hà Tĩnh | infrastructure | traffic | 0.85 |
| Liên tục ngộ độc bánh mì: Nếu không bảo quản lạnh, ổ bánh mì khó trụ nổi 2h ngoài trời nắng? | other | community | 0.60 |
| Công an Khánh Hòa đặt 9 trạm thu nhận mẫu ADN của thân nhân liệt sĩ | community | notice | 0.60 |
| Hà Nội dự kiến di dời cư dân khỏi 246 căn hộ ở Kim Văn - Kim Lũ | notice | other | 0.60 |
| Nuôi 1.000 đàn ong thảo dược trên núi Thất Sơn | other | community | 0.80 |
| Ôtô biến dạng sau khi tông xe bơm bêtông ở Nha Trang | incident | traffic | 0.60 |
| Ôtô chèn ép, húc đổ xe máy của phụ nữ mang thai | incident | traffic | 0.85 |
| Cháy trường học ở Hà Nội, hàng trăm học sinh sơ tán | incident | other | 0.30 |
| Tạm thời giữ lại ruộng dứa trên đại lộ Hoa Lư | notice | infrastructure | 0.50 |
| Bé trai 5 tuổi bị bỏ lại bên đường | community | incident | 0.70 |
| Chung cư 63 năm tuổi chằng chịt cột sắt chống đỡ ở TP HCM | infrastructure | other | 0.50 |
| Từ gánh nước mắm chợ quê đến thương hiệu vào top thế giới | other | community | 0.60 |
| Loạt cơ sở vi phạm ở Hà Nội bị tháo dỡ | notice | other | 0.70 |
| Cầu vượt cửa biển dài nhất miền Trung được đặt tên Cửa Thuận | infrastructure | other | 0.80 |
| Nhà bị ảnh hưởng bởi công trình ngầm có thể được bồi thường | other | infrastructure | 0.60 |
| Hà Nội định giá tối đa 120 triệu USD/km đường sắt đi ngầm | infrastructure | other | 0.80 |
| Nứt núi Hàm Rồng, nhiều hộ dân chuẩn bị di dời | incident | weather | 0.60 |
| Hà Nội sẽ phá dỡ nhà xưởng, kho bãi vi phạm | notice | other | 0.85 |
| 6 voi rừng phá lán trại, vườn chè ở Nghệ An | incident | other | 0.30 |
| Dải phân cách trên đại lộ lớn nhất Ninh Bình thành ruộng dứa | notice | other | 0.40 |
| Hai người tử vong sau tai nạn liên hoàn trên đường Hồ Chí Minh | incident | traffic | 0.90 |
| 12 doanh nghiệp đăng ký tuyển công nhân ECCO Việt Nam | community | other | 0.60 |
| Lương tối thiểu vùng tăng 310.000-390.000 đồng từ năm 2027 | other | notice | 0.60 |
| private item 4 | other | utilities | 0.85 |
| private item 6 | other | traffic | 0.60 |
| private item 8 | incident | traffic | 0.60 |
| private item 10 | other | notice | 0.80 |
| private item 11 | other | notice | 0.60 |
| private item 12 | incident | traffic | 0.40 |
| private item 16 | other | community | 0.60 |
| private item 17 | other | incident | 0.60 |
| private item 25 | community | other | 0.60 |
| private item 26 | community | other | 0.60 |
| private item 27 | other | incident | 0.50 |
| private item 29 | community | other | 0.40 |
