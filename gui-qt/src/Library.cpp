#include "Library.h"
#include "oboromi_core.h"

#include <QBuffer>
#include <QImageReader>
#include <QCryptographicHash>
#include <QDirIterator>
#include <QFile>
#include <QtEndian>
#include <utility>

namespace {

QByteArray readAt(QFile &file, quint64 offset, quint64 length) {
    const auto size = quint64(file.size());
    if (!length || offset > size || length > size - offset || length > 1024 * 1024)
        return {};
    return file.seek(qint64(offset)) ? file.read(qint64(length)) : QByteArray();
}

QString field(const QByteArray &data, int offset, int size) {
    const auto bytes = data.mid(offset, size);
    const auto end = bytes.indexOf('\0');
    return QString::fromUtf8(end < 0 ? bytes : bytes.left(end)).simplified();
}

QImage readCover(QByteArray data) {
    QBuffer buffer(&data);
    buffer.open(QIODevice::ReadOnly);
    QImageReader reader(&buffer, data.startsWith("\x89PNG") ? "PNG" : "JPEG");
    const auto size = reader.size();
    if (size.isEmpty() || size.width() > 4096 || size.height() > 4096)
        return {};
    if (size.width() > 512 || size.height() > 512)
        reader.setScaledSize(size.scaled(512, 512, Qt::KeepAspectRatio));
    return reader.read();
}

void readMetadata(Title &title, const QByteArray &nacp) {
    if (nacp.size() < 0x3070)
        return;
    for (int i = 0; i < 16; ++i) {
        const auto name = field(nacp, i * 0x300, 0x200);
        if (!name.isEmpty()) {
            title.name = name;
            title.publisher = field(nacp, i * 0x300 + 0x200, 0x100);
            break;
        }
    }
    title.version = field(nacp, 0x3060, 0x10);
}

void nupField(void *context, uint16_t tag, const uint8_t *bytes, size_t size) {
    auto &title = *static_cast<Title *>(context);
    const auto data = QByteArray::fromRawData(reinterpret_cast<const char *>(bytes), qsizetype(size));
    switch (tag) {
    case 0: title.programId = QString::fromLatin1(data); break;
    case 2: readMetadata(title, data); break;
    case 3: title.cover = readCover(data); break;
    case 4: title.version = field(data, 0, data.size()); break;
    case 5: title.name = field(data, 0, data.size()); break;
    case 6: title.publisher = field(data, 0, data.size()); break;
    }
}

void readAssets(Title &title, QFile &file, quint32 base) {
    const auto header = readAt(file, base, 0x38);
    if (header.size() != 0x38 || !header.startsWith("ASET"))
        return;
    const auto asset = [&](int pos) {
        const auto offset = qFromLittleEndian<quint64>(header.constData() + pos);
        const auto size = qFromLittleEndian<quint64>(header.constData() + pos + 8);
        if (offset > quint64(file.size()))
            return QByteArray();
        return readAt(file, base + offset, size);
    };
    title.cover = readCover(asset(8));
    readMetadata(title, asset(24));
}

} // namespace

Title Title::demo() {
    Title title;
    title.name = "oboromi demo";
    title.format = "NRO";
    return title;
}

Title Title::fromPath(const QString &path) {
    const QFileInfo entry(path);
    Title title;
    title.path = entry.absoluteFilePath();
    if (entry.isDir()) {
        QDir dir(path);
        QFile main(dir.filePath("main"));
        QFile meta(dir.filePath("main.npdm"));
        if (!QFileInfo(main).isFile() || !QFileInfo(meta).isFile() ||
            !main.open(QIODevice::ReadOnly) || main.size() < 0x100 || main.read(4) != "NSO0" ||
            !meta.open(QIODevice::ReadOnly) || meta.size() < 0x80 || meta.read(4) != "META")
            return {};
        title.format = "ExeFS";
        const auto section = readAt(meta, 0x70, 8);
        if (section.size() == 8 && qFromLittleEndian<quint32>(section.constData() + 4) >= 24) {
            const auto aci = readAt(meta, qFromLittleEndian<quint32>(section.constData()), 24);
            if (aci.startsWith("ACI0") && aci.size() == 24) {
                const auto id = qFromLittleEndian<quint64>(aci.constData() + 16);
                if (id)
                    title.programId = QString("%1").arg(id, 16, 16, QChar('0')).toUpper();
            }
        }
        if (dir.dirName().compare("exefs", Qt::CaseInsensitive) == 0)
            dir.cdUp();
        title.name = dir.dirName();
        QDir control(dir.filePath("control"));
        QFile nacp(control.filePath("control.nacp"));
        if (QFileInfo(nacp).isFile() && nacp.open(QIODevice::ReadOnly))
            readMetadata(title, nacp.read(0x3070));
        const auto icons = control.entryList({"icon_*.dat"}, QDir::Files, QDir::Name);
        if (!icons.isEmpty()) {
            QFile icon(control.filePath(icons.first()));
            if (icon.open(QIODevice::ReadOnly))
                title.cover = readCover(readAt(icon, 0, icon.size()));
        }
    } else {
        if (!entry.isFile())
            return {};
        if (entry.suffix().compare("nup", Qt::CaseInsensitive) == 0) {
            if (!oboromi_nup_info(path.toUtf8().constData(), &title, nupField))
                return {};
            title.format = "NUP";
            if (title.name.isEmpty())
                title.name = entry.completeBaseName();
            return title;
        }
        QFile file(path);
        if (!file.open(QIODevice::ReadOnly))
            return {};
        const auto header = file.read(0x80);
        if (header.size() != 0x80 || header.mid(16, 4) != "NRO0")
            return {};
        const auto size = qFromLittleEndian<quint32>(header.constData() + 0x18);
        if (size < 0x80 || size > file.size())
            return {};
        title.format = "NRO";
        title.name = entry.completeBaseName();
        readAssets(title, file, size);
    }
    return title;
}

QString Title::romfsKey() const {
    return "romfs/" + QCryptographicHash::hash(path.toUtf8(), QCryptographicHash::Sha256).toHex();
}

LibraryScan scanLibrary(const QString &folder, bool recursive) {
    LibraryScan result;
    if (folder.isEmpty() || !QDir(folder).exists())
        return result;

    result.watch.append(folder);
    auto root = Title::fromPath(folder);
    if (!root.format.isEmpty())
        result.titles.append(root);
    QDirIterator entries(folder, QDir::Dirs | QDir::Files | QDir::NoDotAndDotDot |
                         QDir::NoSymLinks, recursive ? QDirIterator::Subdirectories
                                                    : QDirIterator::NoIteratorFlags);
    while (entries.hasNext()) {
        const auto info = entries.nextFileInfo();
        if (!info.isDir() && info.suffix().compare("nro", Qt::CaseInsensitive) != 0 &&
            info.suffix().compare("nup", Qt::CaseInsensitive) != 0)
            continue;
        auto title = Title::fromPath(info.filePath());
        if (info.isDir() || title.format.isEmpty())
            result.watch.append(info.filePath());
        if (!title.format.isEmpty())
            result.titles.append(std::move(title));
    }
    return result;
}
