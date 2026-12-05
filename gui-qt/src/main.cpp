#include <QApplication>
#include <QIcon>
#include <QPainter>
#include <QPixmap>
#include <QRadialGradient>
#include <QSplashScreen>
#include <QTimer>

#include "MainWindow.h"

namespace {

constexpr auto logoPath = ":/oboromi_logo.png";

QPixmap splashPixmap(qreal scale) {
    constexpr int width = 480;
    constexpr int height = 320;
    QPixmap card(qRound(width * scale), qRound(height * scale));
    card.setDevicePixelRatio(scale);
    card.fill(QColor("#16141d"));

    QPainter painter(&card);
    painter.setRenderHint(QPainter::Antialiasing);
    painter.setRenderHint(QPainter::SmoothPixmapTransform);

    QRadialGradient glow(QPointF(width / 2.0, 100), 200);
    glow.setColorAt(0, QColor("#5e4d76"));
    glow.setColorAt(0.55, QColor("#322b45"));
    glow.setColorAt(1, QColor("#16141d"));
    painter.fillRect(QRect(0, 0, width, height), glow);
    painter.setPen(QColor("#514760"));
    painter.drawRect(QRect(0, 0, width - 1, height - 1));

    const QPixmap logo(logoPath);
    const QSize logoSize = logo.size().scaled(172, 172, Qt::KeepAspectRatio);
    const QRect logoRect(QPoint((width - logoSize.width()) / 2, 34), logoSize);
    painter.drawPixmap(logoRect, logo);

    auto font = QApplication::font();
    font.setPixelSize(34);
    font.setWeight(QFont::DemiBold);
    painter.setFont(font);
    painter.setPen(QColor("#f5f0ff"));
    painter.drawText(QRect(0, 218, width, 42), Qt::AlignCenter, "oboromi");

    font.setPixelSize(14);
    font.setWeight(QFont::Normal);
    painter.setFont(font);
    painter.setPen(QColor("#c1b6d0"));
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
    QApplication app(argc, argv);
    app.setApplicationName("oboromi");
    app.setOrganizationName("Nikilite");
    app.setWindowIcon(QIcon(logoPath));

    showSplashThenMainWindow();

    return app.exec();
}
