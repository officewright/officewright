"""Checks how officewright-pdf puts JPEG and PNG files into a PDF, with tools that share no
code with it. The images are made by images.py and drawn by the example `images`:

- qpdf validates the file structure;
- pdfimages lists each image with its size, colour space, bit depth and encoding: JPEG
  files and plain PNG files passed through, other PNG files with a soft mask;
- pdftoppm renders every image with its colours where the page puts it, and its
  transparent parts show the green square behind it;
- what files hold beside their pictures is not in the PDF, packed or unpacked by qpdf, and
  pdftoppm and pdfimages show the pictures as those of files that hold nothing else;
- pdfimages takes parts cut out of PNG and JPEG files back out of the PDF: they hold the
  pixels of the part and no others, and pdftoppm shows a part of a JPEG file whole.

OW_IMAGES must point at the example's binary (scripts/check.sh sets it).
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import images
from test_primitives import pixel, render

REPOSITORY = Path(__file__).resolve().parent.parent.parent
SEEDS = REPOSITORY / "fuzz" / "seeds"

BACKGROUND = (0, 128, 0)


def cyan(rgb):
    """poppler converts CMYK to RGB as printing inks look, not by inverting: process cyan
    comes out about (0, 172, 239). Inverted samples left uninverted would be black."""
    r, g, b = rgb
    return r < 40 and g > 120 and b > 200


def magenta(rgb):
    """Process magenta, about (236, 0, 139)."""
    r, g, b = rgb
    return r > 200 and g < 40 and b > 100


# For each image, points as fractions of its width and height from its top left, and
# their colour.
COLOURS = {
    "rgb.png": [((0.25, 0.25), images.RED), ((0.75, 0.25), images.GREEN), ((0.25, 0.75), images.BLUE), ((0.75, 0.75), images.WHITE)],
    "palette.png": [((0.25, 0.5), images.RED), ((0.75, 0.5), BACKGROUND)],
    "rgba.png": [((0.25, 0.5), images.BLUE), ((0.75, 0.5), BACKGROUND)],
    "gray16.png": [((0.25, 0.5), images.BLACK), ((0.75, 0.5), images.WHITE)],
    "adam7.png": [((0.25, 0.25), images.RED), ((0.75, 0.25), images.GREEN), ((0.25, 0.75), images.BLUE), ((0.75, 0.75), images.WHITE)],
    "gray-key.png": [((0.25, 0.5), BACKGROUND), ((0.75, 0.5), images.BLACK)],
    "gray.jpg": [((0.25, 0.5), images.BLACK), ((0.75, 0.5), images.WHITE)],
    "ycbcr.jpg": [((0.25, 0.5), images.RED), ((0.75, 0.5), images.BLUE)],
    "palette-alpha.png": [((0.25, 0.5), images.RED), ((0.75, 0.5), BACKGROUND)],
    "filtered.png": [],
    "filtered-decoded.png": [],
    "cmyk.jpg": [((0.25, 0.5), cyan), ((0.75, 0.5), magenta)],
    "alpha-filtered.png": [],
    "alpha-decoded.png": [],
    "photo.jpg": [],
    "photo-progressive.jpg": [],
    "hidden.png": [],
    "hidden.jpg": [],
}


# Parts of the PNG files to cut out: columns and rows to begin at, width and height.
PARTS = {
    "rgb.png": (1, 0, 1, 2),
    "palette.png": (1, 0, 1, 1),
    "rgba.png": (1, 0, 1, 1),
    "gray16.png": (1, 0, 1, 1),
    "adam7.png": (3, 2, 4, 5),
    "gray-key.png": (0, 0, 1, 1),
    "filtered.png": (5, 7, 50, 41),
    "filtered-decoded.png": (5, 7, 50, 41),
    "palette-alpha.png": (1, 0, 1, 1),
    "alpha-filtered.png": (5, 7, 50, 41),
    "alpha-decoded.png": (5, 7, 50, 41),
    "hidden.png": (5, 7, 50, 41),
}


# Parts of the JPEG files, as above; an MCU of photo.jpg has 16 by 16 pixels, one of the
# others 8 by 8.
JPEG_PARTS = {
    "gray.jpg": [(9, 1, 6, 5), (8, 0, 8, 8)],
    "ycbcr.jpg": [(9, 1, 6, 5), (0, 0, 7, 8)],
    "photo.jpg": [(21, 9, 30, 27), (16, 16, 16, 16), (40, 30, 21, 15), (0, 0, 5, 5), (31, 31, 1, 1)],
    "photo-progressive.jpg": [(21, 9, 30, 27), (40, 30, 21, 15)],
    "hidden.jpg": [(21, 9, 30, 27)],
}


def extracted(pdf, directory):
    """The images pdfimages takes out of `pdf` on its first page, in order, each as its rows
    of samples and the bytes a pixel has."""
    root = Path(directory) / "taken"
    root.mkdir()
    subprocess.run(["pdfimages", str(pdf), str(root / "image")], check=True)
    taken = []
    for path in sorted(root.iterdir()):
        kind, size, samples = path.read_bytes().split(b"\n", 2)
        width, height = map(int, size.split())
        if kind == b"P4":
            # A mask of one bit a pixel, eight to a byte: one byte for each here.
            stride = (width + 7) // 8
            rows = [samples[y * stride : (y + 1) * stride] for y in range(height)]
            taken.append(([bytes(row[x // 8] >> (7 - x % 8) & 1 for x in range(width)) for row in rows], 1))
            continue
        most, samples = samples.split(b"\n", 1)
        assert most == b"255", path.name
        pixel_bytes = {b"P5": 1, b"P6": 3}[kind]
        stride = width * pixel_bytes
        taken.append(([samples[y * stride : (y + 1) * stride] for y in range(height)], pixel_bytes))
    return taken


def draw(directory):
    """The PDF of every test image, and the example's stderr."""
    paths = []
    for name, data, _ in images.samples():
        path = Path(directory) / name
        path.write_bytes(data)
        paths.append(str(path))
    pdf = Path(directory) / "images.pdf"
    result = subprocess.run([os.environ["OW_IMAGES"], str(pdf), *paths], capture_output=True, check=True)
    return pdf, result.stderr.decode("utf-8")


class ImagesTest(unittest.TestCase):
    def test_qpdf_finds_no_errors_or_warnings(self):
        with tempfile.TemporaryDirectory() as directory:
            pdf, stderr = draw(directory)
            self.assertEqual(stderr, "")
            # 16-bit samples make the file PDF 1.5.
            self.assertTrue(pdf.read_bytes().startswith(b"%PDF-1.5\n"))
            result = subprocess.run(["qpdf", "--check", str(pdf)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_pdfimages_lists_each_image_as_it_went_in(self):
        with tempfile.TemporaryDirectory() as directory:
            pdf, _ = draw(directory)
            lines = subprocess.run(["pdfimages", "-list", str(pdf)], capture_output=True, text=True, check=True)
            listed = []
            for line in lines.stdout.splitlines()[2:]:
                # page num type width height color comp bpc enc interp object ID ...
                fields = line.split()
                listed.append((fields[2], int(fields[3]), int(fields[4]), fields[5], int(fields[6]), int(fields[7]), fields[8]))
            expected = [entry for _, _, entries in images.samples() for entry in entries]
            self.assertEqual(listed, expected)

    def test_images_render_with_their_colours_and_transparency(self):
        with tempfile.TemporaryDirectory() as directory:
            pdf, _ = draw(directory)
            image, stderr = render(pdf)
            self.assertEqual(stderr, "")
            for i, (name, _, _) in enumerate(images.samples()):
                x = 40 + 130 * (i % 4)
                y = 680 - 130 * (i // 4)
                for (u, v), colour in COLOURS[name]:
                    with self.subTest(image=name, at=(u, v)):
                        actual = pixel(image, int(x + 100 * u), int(y + 100 * (1 - v)))
                        if callable(colour):
                            self.assertTrue(colour(actual), f"{actual} is not {colour.__name__}")
                            continue
                        # JPEG and the conversion of YCbCr are not exact.
                        tolerance = 12 if name.endswith(".jpg") else 0
                        self.assertTrue(
                            all(abs(a - e) <= tolerance for a, e in zip(actual, colour)),
                            f"{actual} is not {colour}",
                        )

    def test_our_unfiltering_draws_what_poppler_draws(self):
        """The same filtered pixels, for poppler to unfilter and decoded by officewright,
        render the same: a file passed through, and one whose colours and alpha are taken
        apart as they are filtered."""
        with tempfile.TemporaryDirectory() as directory:
            pdf, _ = draw(directory)
            image, _ = render(pdf)
            names = [name for name, _, _ in images.samples()]

            def cell(name):
                i = names.index(name)
                x = 40 + 130 * (i % 4)
                y = 680 - 130 * (i // 4)
                return [pixel(image, x + dx, y + dy) for dx in range(1, 99) for dy in range(1, 99)]

            for names_of_pair in (("filtered.png", "filtered-decoded.png"), ("alpha-filtered.png", "alpha-decoded.png")):
                with self.subTest(images=names_of_pair):
                    filtered, decoded = map(cell, names_of_pair)
                    self.assertGreater(len(set(filtered)), 100)
                    self.assertEqual(filtered, decoded)
            # The seven PNG files whose colours PDF takes as they are keep their predictors (rgb,
            # palette, gray16, gray-key, palette-alpha, filtered and hidden), and so do the
            # colours and the alpha of alpha-filtered; the two that were decoded have none.
            self.assertEqual(pdf.read_bytes().count(b"/Predictor 15"), 9)

    def test_what_files_hold_beside_their_pictures_stays_out(self):
        files = {name: data for name, data, _ in images.samples()}
        for name, alone in (("hidden.png", "filtered.png"), ("hidden.jpg", "photo-progressive.jpg")):
            with self.subTest(image=name), tempfile.TemporaryDirectory() as directory:
                rows, renders = [], []
                for file in (name, alone):
                    path = Path(directory) / file
                    path.write_bytes(files[file])
                    pdf = path.with_suffix(".pdf")
                    subprocess.run([os.environ["OW_IMAGES"], str(pdf), str(path)], check=True)
                    unpacked = path.with_suffix(".unpacked.pdf")
                    subprocess.run(["qpdf", "--qdf", str(pdf), str(unpacked)], check=True)
                    for written in (pdf, unpacked):
                        self.assertNotIn(images.HIDDEN, written.read_bytes())
                    (Path(directory) / f"{file}-taken").mkdir()
                    rows.append(extracted(pdf, Path(directory) / f"{file}-taken"))
                    renders.append(render(pdf))
                self.assertIn(images.HIDDEN, files[name])
                self.assertEqual(rows[0], rows[1])
                self.assertEqual(renders[0], renders[1])
                if name.endswith(".jpg"):
                    root = Path(directory) / "file"
                    pdf = (Path(directory) / name).with_suffix(".pdf")
                    subprocess.run(["pdfimages", "-j", str(pdf), str(root)], check=True)
                    self.assertEqual(root.with_name("file-000.jpg").read_bytes(), files[alone])

    def test_a_part_of_a_png_file_holds_its_pixels_and_no_others(self):
        for name, data, listed in images.samples():
            if name not in PARTS:
                continue
            with self.subTest(image=name), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / name
                path.write_bytes(data)
                left, top, width, height = PARTS[name]
                taken = {}
                for key, argument in (("whole", path), ("part", f"{path}@{left},{top},{width},{height}")):
                    pdf = Path(directory) / f"{key}.pdf"
                    subprocess.run([os.environ["OW_IMAGES"], str(pdf), str(argument)], check=True)
                    result = subprocess.run(["qpdf", "--check", str(pdf)], capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    (Path(directory) / key).mkdir()
                    taken[key] = extracted(pdf, Path(directory) / key)
                # The image, and its soft mask if the whole has one.
                self.assertEqual(len(taken["whole"]), len(listed))
                self.assertEqual(len(taken["part"]), len(listed))
                for (whole, size), (part, part_size) in zip(taken["whole"], taken["part"]):
                    self.assertEqual(size, part_size)
                    rows = [row[left * size : (left + width) * size] for row in whole[top : top + height]]
                    self.assertEqual(part, rows)

    def test_a_part_of_a_jpeg_file_holds_its_pixels_and_repeats_its_edge(self):
        files = {name: data for name, data, _ in images.samples()}
        for name, part in [(name, part) for name, parts in JPEG_PARTS.items() for part in parts]:
            with self.subTest(image=name, part=part), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / name
                path.write_bytes(files[name])
                taken = {}
                for key, argument in (("whole", path), ("part", f"{path}@{','.join(map(str, part))}")):
                    pdf = Path(directory) / f"{key}.pdf"
                    subprocess.run([os.environ["OW_IMAGES"], str(pdf), str(argument)], check=True)
                    result = subprocess.run(["qpdf", "--check", str(pdf)], capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    (Path(directory) / key).mkdir()
                    taken[key] = extracted(pdf, Path(directory) / key)
                [(whole, size)], [(cut, cut_size)] = taken["whole"], taken["part"]
                self.assertEqual(size, cut_size)
                left, top, width, height = part
                mcu = 16 if name.startswith(("photo", "hidden")) else 8
                before, above = left % mcu, top % mcu
                self.assertEqual((len(cut[0]) // size, len(cut)), (before + width, above + height))
                right, bottom = left + width, top + height
                for y, row in enumerate(cut):
                    for x in range(len(row) // size):
                        # Where it is in the whole image, or the pixel of the part next to it.
                        column, line = max(left - before + x, left), max(top - above + y, top)
                        differs = max(
                            abs(row[x * size + c] - whole[line][column * size + c]) for c in range(size)
                        )
                        # An MCU that no edge cuts is the same; its outermost pixels are
                        # blended with the colours of the next one.
                        across, down = column // mcu * mcu, line // mcu * mcu
                        same = (
                            across >= left
                            and down >= top
                            and (across + mcu <= right or right == len(whole[0]) // size)
                            and (down + mcu <= bottom or bottom == len(whole))
                            and 0 < column % mcu < mcu - 1
                            and 0 < line % mcu < mcu - 1
                        )
                        self.assertLessEqual(differs, 0 if same else 40, f"pixel {x}, {y}")

    def test_a_part_of_a_jpeg_file_fills_the_place_of_the_image(self):
        red, green, blue, white, black = (
            images.ycbcr(*colour)
            for colour in (images.RED, images.GREEN, images.BLUE, images.WHITE, images.BLACK)
        )
        # Blocks of 8 by 8 pixels, of which the part takes the middle: half of the outer
        # columns and of both rows.
        data = images.jpeg(24, 16, [[red, white, blue], [black, red, white]])
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "blocks.jpg"
            path.write_bytes(data)
            pdf = Path(directory) / "blocks.pdf"
            subprocess.run([os.environ["OW_IMAGES"], str(pdf), f"{path}@4,4,16,8"], check=True)
            image, stderr = render(pdf)
            self.assertEqual(stderr, "")
            rows = [(images.RED, images.WHITE, images.BLUE), (images.BLACK, images.RED, images.WHITE)]
            for down, colours in enumerate(rows):
                for columns, colour in zip(((1, 23), (27, 73), (77, 98)), colours):
                    for x in columns:
                        for y in (2 + 50 * down, 47 + 50 * down):
                            actual = pixel(image, 40 + x, 780 - y)
                            self.assertTrue(
                                all(abs(a - e) <= 12 for a, e in zip(actual, colour)),
                                f"{x}, {y}: {actual} is not {colour}",
                            )

    def test_the_fuzz_seeds_are_what_images_py_writes(self):
        with tempfile.TemporaryDirectory() as directory:
            images.write_seeds(directory)
            for kind in ("png", "jpeg"):
                written = sorted(p.name for p in (Path(directory) / kind).iterdir())
                committed = sorted(p.name for p in (SEEDS / kind).iterdir())
                self.assertEqual(committed, written, f"run: python3 tests/pdf-output/images.py fuzz/seeds")
                for name in written:
                    self.assertEqual(
                        (SEEDS / kind / name).read_bytes(),
                        (Path(directory) / kind / name).read_bytes(),
                        f"fuzz/seeds/{kind}/{name} differs; run: python3 tests/pdf-output/images.py fuzz/seeds",
                    )
