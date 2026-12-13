from io import BytesIO
from pathlib import Path

from django.core.files.uploadedfile import InMemoryUploadedFile
from PIL import Image


def compress_image_with_resize(input_file, target_size, *, max_side=None):
    """Resize once per resolution, reusing the pixels across WebP quality attempts."""
    with Image.open(input_file) as image:
        if max_side:
            image.thumbnail((max_side, max_side), Image.Resampling.LANCZOS)
        while True:
            for quality in range(95, 0, -5):
                output = BytesIO()
                image.save(output, 'WEBP', quality=quality)
                size = output.tell()
                if size <= target_size:
                    output.seek(0)
                    return InMemoryUploadedFile(
                        output,
                        None,
                        Path(input_file.name).with_suffix('.webp').name,
                        'image/webp',
                        size,
                        None,
                    )
            if max(image.size) <= 64:
                raise ValueError('Cannot fit image within the upload limit')
            side = int(max(image.size) * 0.9)
            image.thumbnail((side, side), Image.Resampling.LANCZOS)
