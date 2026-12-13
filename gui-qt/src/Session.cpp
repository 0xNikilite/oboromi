#include "Session.h"
#include "Library.h"
#include "LogConsole.h"
#include <QProgressBar>
#include <QStackedWidget>
#include "oboromi_core.h"

#include <QApplication>
#include <QClipboard>
#include <QFontDatabase>
#include <QLabel>
#include <QPlainTextEdit>
#include <QPushButton>
#include <QSettings>
#include <QVBoxLayout>
#include <cstdio>

namespace {
void printLine(const char *line) {
    std::puts(line);
    std::fflush(stdout);
}
}

int Session::runGuest(const QStringList &args) {
    if (args.size() != 6)
        return 2;
    const auto path = args.at(3).toUtf8();
    if (args.at(2) == "NRO") {
        return oboromi_run_homebrew(path.isEmpty() ? nullptr : path.constData(), printLine) ? 0 : 1;
    }
    if (args.at(2) == "NUP")
        return oboromi_run_nup(path.constData(), args.at(5).toUInt(), printLine) ? 0 : 1;
    if (args.at(2) != "ExeFS")
        return 2;
    const auto image = args.at(4).toUtf8();
    return oboromi_run_exefs(path.constData(), image.isEmpty() ? nullptr : image.constData(),
                             args.at(5).toUInt(), printLine) ? 0 : 1;
}

Session::Session(const Title &title, QWidget *parent, LogConsole *console)
    : QDialog(parent), console(console), filter(QSettings().value("logFilter", 0).toInt()) {
    setWindowTitle("oboromi / " + title.name);
    resize(parent ? parent->size() : QSize(1024, 576));
    auto *layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);
    auto *views = new QStackedWidget;
    auto *screen = new QWidget;
    screen->setObjectName("screen");
    screen->setAttribute(Qt::WA_StyledBackground);
    auto *center = new QVBoxLayout(screen);
    center->setContentsMargins(40, 30, 40, 30);
    center->setSpacing(14);
    center->addStretch();
    if (!title.cover.isNull()) {
        auto *icon = new QLabel;
        icon->setPixmap(QPixmap::fromImage(title.cover).scaled(112, 112, Qt::KeepAspectRatio, Qt::SmoothTransformation));
        center->addWidget(icon, 0, Qt::AlignHCenter);
    }
    auto *heading = new QLabel;
    heading->setTextFormat(Qt::PlainText);
    heading->setText(title.name);
    heading->setObjectName("title");
    heading->setWordWrap(true);
    heading->setAlignment(Qt::AlignCenter);
    center->addWidget(heading);
    state = new QLabel;
    state->setTextFormat(Qt::PlainText);
    state->setObjectName("muted");
    state->setWordWrap(true);
    state->setAlignment(Qt::AlignCenter);
    center->addWidget(state);
    progress = new QProgressBar;
    progress->setTextVisible(false);
    progress->setFixedSize(320, 4);
    center->addWidget(progress, 0, Qt::AlignHCenter);
    center->addStretch();
    views->addWidget(screen);
    output = new QPlainTextEdit;
    output->setReadOnly(true);
    output->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    output->setMaximumBlockCount(4000);
    views->addWidget(output);
    layout->addWidget(views, 1);
    auto *buttons = new QHBoxLayout;
    buttons->setContentsMargins(12, 8, 12, 8);
    auto *logs = new QPushButton("Logs");
    logs->setCheckable(true);
    buttons->addWidget(logs);
    auto *copy = new QPushButton("copy results");
    copy->hide();
    buttons->addWidget(copy);
    connect(logs, &QPushButton::toggled, this, [views, copy](bool show) {
        views->setCurrentIndex(show ? 1 : 0);
        copy->setVisible(show);
    });
    buttons->addStretch();
    restart = new QPushButton("Run again");
    stop = new QPushButton("Stop");
    buttons->addWidget(restart);
    buttons->addWidget(stop);
    layout->addLayout(buttons);
    connect(copy, &QPushButton::clicked, this, [this] {
        QApplication::clipboard()->setText(output->toPlainText());
    });
    connect(restart, &QPushButton::clicked, this, [this, logs] {
        logs->setChecked(false);
        start();
    });
    connect(stop, &QPushButton::clicked, this, [this] {
        stopped = true;
        process.kill();
    });

    QSettings settings;
    process.setProgram(QCoreApplication::applicationFilePath());
    process.setArguments({"--guest", title.format, title.path,
                          settings.value(title.romfsKey()).toString(),
                          settings.value("timeout", 60).toString()});
    process.setProcessChannelMode(QProcess::MergedChannels);
    connect(&process, &QProcess::readyReadStandardOutput, this, &Session::readOutput);
    connect(&process, &QProcess::errorOccurred, this, [this](QProcess::ProcessError error) {
        if (error == QProcess::FailedToStart)
            finished(process.errorString(), true);
    });
    connect(&process, &QProcess::finished, this, [this](int code, QProcess::ExitStatus exit) {
        readOutput();
        if (stopped)
            finished("Stopped by user");
        else if (exit == QProcess::CrashExit)
            finished("Emulator process crashed", true);
        else if (code != 0)
            finished(error.isEmpty() ? "Guest stopped with an error" : error);
        else
            finished("Session ended");
    });
    start();
}

void Session::start() {
    stopped = false;
    output->clear();
    error.clear();
    state->setText("Opening " + process.arguments().at(1));
    progress->setRange(0, 0);
    progress->show();
    restart->setEnabled(false);
    stop->setEnabled(true);
    process.start();
}

void Session::readOutput() {
    while (process.canReadLine() || (process.state() == QProcess::NotRunning && process.bytesAvailable())) {
        auto line = process.readLine();
        if (line.endsWith('\n')) line.chop(1);
        if (line.endsWith('\r')) line.chop(1);
        const auto text = QString::fromUtf8(line);
        const bool failed = text.startsWith("Stopped:");
        if (failed) {
            error = text;
        } else if (text.startsWith("Loading ") && text.endsWith(" modules")) {
            progress->setRange(0, text.section(' ', 1, 1).toInt());
            progress->setValue(0);
            state->setText(text);
        } else if (text.startsWith("Loaded ")) {
            if (progress->maximum() > 0)
                progress->setValue(progress->value() + 1);
            state->setText(text);
        } else if (text.startsWith("Mapped ")) {
            state->setText("Mapping " + text.section(' ', 1, 1));
        } else if (text.startsWith("A64 entry at ")) {
            progress->hide();
            state->setText("Running on CPU / game rendering is in development");
        }
        output->appendPlainText(text);
        if (console && (filter == 0 || (filter == 1 && text.startsWith("Guest:")) || (filter == 2 && failed)))
            console->append(text);
    }
}

void Session::finished(const QString &status, bool processError) {
    if (processError && console && filter != 1)
        console->append(status);
    progress->hide();
    state->setText(status);
    stop->setEnabled(false);
    restart->setEnabled(true);
}

void Session::reject() {
    if (process.state() != QProcess::NotRunning) {
        stopped = true;
        process.kill();
        process.waitForFinished(1500);
    }
    QDialog::reject();
}
