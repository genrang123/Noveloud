// Both current-job notices and historical attempts use the same safe categories.
export function requestFailureLabel(attempt, t) {
  if (!['uncertain', 'invalid', 'error'].includes(attempt.status)) return '';
  switch (attempt.failure_code) {
    case 'connect_timeout': return t('Hết thời gian thiết lập kết nối');
    case 'response_timeout': return t('Hết thời gian chờ phản hồi');
    case 'disconnected': return t('Kết nối bị ngắt khi chờ phản hồi');
    case 'schema': return t('JSON sai cấu trúc');
    case 'cancelled': return t('Yêu cầu đã bị ngắt');
  }
  if (attempt.http_status >= 300) return t('Lỗi HTTP {code}', { code: attempt.http_status });
  if (attempt.status === 'invalid') return t('Phản hồi không hợp lệ');
  if (attempt.sent === false) return t('Không gửi được yêu cầu');
  if (attempt.status === 'uncertain' && !attempt.http_status && attempt.timings?.headers != null) {
    return t('Chưa nhận được phản hồi HTTP');
  }
  return attempt.status === 'uncertain' ? t('Chưa rõ kết quả yêu cầu') : t('Yêu cầu AI thất bại');
}

export function requestTiming(attempt, t, number) {
  const parts = [];
  const seconds = (ms) => number(ms / 1000, { maximumFractionDigits: 2 });
  const { connect, headers } = attempt.timings || {};
  if (Number.isFinite(connect)) parts.push(t('Kết nối {time} giây', { time: seconds(connect) }));
  if (Number.isFinite(headers)) parts.push(t('Chờ HTTP {time} giây', { time: seconds(headers) }));
  return parts.join(' · ');
}
