// Vietnamese: the reference language (docs/specs/web.md, "Languages"). Every other
// language has exactly these keys, placeholders ({name}) and plural forms.
export const vi = {
  'app.title': 'Observe',
  'app.tagline': 'Tin tức quanh bạn ở TP.HCM',
  'language.label': 'Ngôn ngữ',
  'filters.label': 'Loại tin',
  'filters.all': 'Tất cả',
  'map.label': 'Bản đồ tin tức TP.HCM',
  'map.loading': 'Đang tải…',
  'map.zoomIn': 'Phóng to để xem tin',
  'map.unavailable': 'Không tải được dữ liệu. Thử lại sau.',
  'map.cluster': { one: '{count} địa điểm', other: '{count} địa điểm' },
  'map.tapHint': 'Chạm vào bản đồ để xem tin quanh điểm đó',
  'panel.feed': 'Toàn thành phố',
  'panel.spot': 'Quanh đây',
  'panel.close': 'Đóng',
  'feed.empty': 'Chưa có tin toàn thành phố.',
  'feed.more': { one: 'Thêm {count} tin', other: 'Thêm {count} tin' },
  'feed.loadMore': 'Xem thêm',
  'spot.radius': 'Trong vòng {metres} m',
  'spot.empty': 'Không có tin nào quanh đây.',
  'spot.distance': 'cách {metres} m',
  'spot.here': 'ngay đây',
  'story.updated': 'Cập nhật {when}',
  'story.sources': { one: '{count} nguồn', other: '{count} nguồn' },
  'story.official': 'Có xác nhận chính thức',
  'story.sourceLink': 'Nguồn',
  'place.stories': { one: '{count} tin', other: '{count} tin' },
  'category.incident': 'Sự cố',
  'category.traffic': 'Giao thông',
  'category.utilities': 'Điện nước',
  'category.notice': 'Thông báo',
  'category.weather': 'Thời tiết',
  'category.infrastructure': 'Hạ tầng',
  'category.community': 'Cộng đồng',
  'category.other': 'Khác',
  'state.emerging': 'Mới xuất hiện',
  'state.confirmed': 'Đã xác nhận',
  'state.updating': 'Đang cập nhật',
  'state.resolving': 'Sắp kết thúc',
  'state.resolved': 'Đã kết thúc',
  'map.attribution': '© Những người đóng góp OpenStreetMap',
} as const;

/** Plural forms a language may need (Unicode CLDR); `other` is always there. */
export type PluralForms = { readonly other: string } & Partial<Record<'zero' | 'one' | 'two' | 'few' | 'many', string>>;
/** A message: text, or text per plural form (by the `count` parameter). */
export type Message = string | PluralForms;
export type MessageKey = keyof typeof vi;
/** What every language provides: the same keys, each a message of the same kind. */
export type Messages = { readonly [K in MessageKey]: (typeof vi)[K] extends string ? string : PluralForms };
