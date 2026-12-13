#include <QFile>
#include <QApplication>
#include <QIcon>
#include <QLoggingCategory>
#include <QPainter>
#include <QPixmap>
#include <QRadialGradient>
#include <QSplashScreen>
#include <QTimer>

#include "MainWindow.h"
#include "LogConsole.h"
#include "Session.h"

namespace {

constexpr auto logoPath = ":/oboromi_logo.png";

QtMessageHandler previousHandler;

void waylandMessageHandler(QtMsgType type, const QMessageLogContext &context, const QString &message) {
    if (type == QtWarningMsg &&
        (message == "This plugin supports grabbing the mouse only for popup windows" ||
         message == "This plugin supports grabbing the mouse only for popup window"))
        return;
    previousHandler(type, context, message);
}

QPixmap splashPixmap(qreal scale) {
    constexpr int width = 480;
    constexpr int height = 320;
    QPixmap card(qRound(width * scale), qRound(height * scale));
    card.setDevicePixelRatio(scale);
    card.fill(QColor("#1b1c1d"));

    QPainter painter(&card);
    painter.setRenderHint(QPainter::Antialiasing);
    painter.setRenderHint(QPainter::SmoothPixmapTransform);

    QRadialGradient glow(QPointF(width / 2.0, 100), 200);
    glow.setColorAt(0, QColor("#3b5059"));
    glow.setColorAt(0.55, QColor("#253035"));
    glow.setColorAt(1, QColor("#1b1c1d"));
    painter.fillRect(QRect(0, 0, width, height), glow);
    painter.setPen(QColor("#41494c"));
    painter.drawRect(QRect(0, 0, width - 1, height - 1));

    const QPixmap logo(logoPath);
    const QSize logoSize = logo.size().scaled(172, 172, Qt::KeepAspectRatio);
    const QRect logoRect(QPoint((width - logoSize.width()) / 2, 34), logoSize);
    painter.drawPixmap(logoRect, logo);

    auto font = QApplication::font();
    font.setPixelSize(34);
    font.setWeight(QFont::DemiBold);
    painter.setFont(font);
    painter.setPen(QColor("#ebebe8"));
    painter.drawText(QRect(0, 218, width, 42), Qt::AlignCenter, "oboromi");

    font.setPixelSize(14);
    font.setWeight(QFont::Normal);
    painter.setFont(font);
    painter.setPen(QColor("#b3b4b1"));
    painter.drawText(QRect(0, 269, width, 22), Qt::AlignCenter, "Switch 2 emulator");

    painter.end();
    return card;
}

void showSplashThenMainWindow() {
    auto *splash = new QSplashScreen(splashPixmap(qApp->devicePixelRatio()));
    splash->show();

    auto *window = new MainWindow;
    window->setAttribute(Qt::WA_DeleteOnClose);
    QTimer::singleShot(650, window, [splash, window] {
        window->show();
        splash->finish(window);
        splash->deleteLater();
    });
}

} // namespace

int main(int argc, char *argv[]) {
    if (argc == 3 && QByteArray(argv[1]) == "--console") {
        QCoreApplication console(argc, argv);
        return LogConsole::follow(console.arguments().at(2));
    }
    if (argc > 1 && QByteArray(argv[1]) == "--guest") {
        QCoreApplication guest(argc, argv);
        return Session::runGuest(guest.arguments());
    }
    QLoggingCategory::setFilterRules("kf.kio.widgets.kdirmodel.debug=false\n"
                                     "kf.kio.widgets.kdirmodel.info=false\n"
                                     "kf.kio.widgets.kdirmodel.warning=false");
    QApplication app(argc, argv);
    if (app.platformName().startsWith("wayland"))
        previousHandler = qInstallMessageHandler(waylandMessageHandler);
    app.setStyle("Fusion");
    auto palette = app.palette();
    palette.setColor(QPalette::Window, QColor("#222324"));
    palette.setColor(QPalette::Base, QColor("#1b1c1d"));
    palette.setColor(QPalette::Button, QColor("#2c2d2e"));
    palette.setColor(QPalette::Text, QColor("#ebebe8"));
    palette.setColor(QPalette::WindowText, QColor("#ebebe8"));
    palette.setColor(QPalette::ButtonText, QColor("#ebebe8"));
    palette.setColor(QPalette::Highlight, QColor("#414344"));
    palette.setColor(QPalette::HighlightedText, QColor("#f6f6f4"));
    palette.setColor(QPalette::Accent, QColor("#81bbd0"));
    app.setPalette(palette);
    QFile style(":/style.qss");
    if (style.open(QIODevice::ReadOnly))
        app.setStyleSheet(QString::fromUtf8(style.readAll()));
    app.setApplicationName("oboromi");
    app.setOrganizationName("Nikilite");
    app.setWindowIcon(QIcon(logoPath));

    showSplashThenMainWindow();

    return app.exec();
}
