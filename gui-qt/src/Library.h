#pragma once

#include <QImage>
#include <QList>
#include <QString>
#include <QStringList>

struct Title {
    QString name;
    QString format;
    QString path;
    QString version;
    QString publisher;
    QImage cover;
    QString programId;

    static Title demo();
    static Title fromPath(const QString &path);
    QString romfsKey() const;
};

struct LibraryScan {
    QList<Title> titles;
    QStringList watch;
};

LibraryScan scanLibrary(const QString &folder, bool recursive);
