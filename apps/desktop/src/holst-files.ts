export function isPicture(file: File) {
  return ['image/jpeg', 'image/png', 'image/webp'].includes(file.type);
}

export async function picture(file: File): Promise<string> {
  if (!isPicture(file) || file.size > 8 * 1024 * 1024) throw new Error('Выбери JPEG, PNG или WebP до 8 МиБ.');
  const bitmap = await createImageBitmap(file);
  try {
    const scale = Math.min(1, 640 / bitmap.width, 480 / bitmap.height);
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.floor(bitmap.width * scale));
    canvas.height = Math.max(1, Math.floor(bitmap.height * scale));
    const context = canvas.getContext('2d', { alpha: false });
    if (!context) throw new Error('Не удалось подготовить изображение.');
    context.fillStyle = '#fff';
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    for (const quality of [0.8, 0.6, 0.4, 0.25]) {
      const url = canvas.toDataURL('image/jpeg', quality);
      const data = url.slice('data:image/jpeg;base64,'.length);
      if (url.startsWith('data:image/jpeg;base64,') && data.length <= 65_536) return data;
    }
    throw new Error('Изображение не помещается на холст после преобразования.');
  } finally { bitmap.close(); }
}

export function base64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error('Не удалось прочитать файл.'));
    reader.onload = () => {
      const data = (reader.result as string).split(',')[1];
      if (data) resolve(data);
      else reject(new Error('Файл пустой.'));
    };
    reader.readAsDataURL(file);
  });
}

export function saveDownload(file: { name: string; data: string }) {
  const bytes = Uint8Array.from(atob(file.data), (char) => char.charCodeAt(0));
  const url = URL.createObjectURL(new Blob([bytes], { type: 'application/octet-stream' }));
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = file.name;
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30_000);
}
