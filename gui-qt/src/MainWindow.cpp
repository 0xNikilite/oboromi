#include "MainWindow.h"

#include <QClipboard>
#include <QDesktopServices>
#include <QFileDialog>
#include <QFileInfo>
#include <QFontDatabase>
#include <QFrame>
#include <QGuiApplication>
#include <QKeySequence>
#include <QHBoxLayout>
#include <QLabel>
#include <QListWidget>
#include <QMenuBar>
#include <QPalette>
#include <QPixmap>
#include <QPushButton>
#include <QStringList>
#include <QUrl>
#include <QVBoxLayout>
#include <QWidget>
#include <QtConcurrent/QtConcurrent>

#include "RustBridge.h"
#include "TextureDemo.h"

namespace {

QColor colorForLine(const QString &line, const QPalette &palette) {
    const bool dark = palette.color(QPalette::Base).lightness() < 128;
    if (!line.startsWith("Guest:")) {
        if (line.startsWith("Stopped:"))
            return dark ? QColor(255, 188, 90) : QColor(139, 80, 0);
        if (line.startsWith("Guest returned") || line.startsWith("Guest exited") ||
            line.contains("PASS"))
            return dark ? QColor(90, 230, 120) : QColor(0, 110, 40);
        if (line.contains("FAIL"))
            return dark ? QColor(255, 110, 110) : QColor(175, 20, 20);
    }
    return palette.color(QPalette::Text);
}

}

MainWindow::MainWindow(QWidget *parent) : QMainWindow(parent) {
    setWindowTitle("oboromi");
    resize(880, 600);

    buildMenuBar();
    buildUi();

    connect(&m_runWatcher, &QFutureWatcher<std::vector<std::string>>::finished, this, [this] {
        delete m_logList->takeItem(m_logList->count() - 1);
        const auto lines = m_runWatcher.result();
        if (!lines.empty() && m_logList->item(0)->text() == QString::fromStdString(lines.front()))
            delete m_logList->takeItem(0);
        for (const auto &line : lines) {
            auto *item = new QListWidgetItem(QString::fromStdString(line));
            item->setForeground(colorForLine(item->text(), m_logList->palette()));
            m_logList->addItem(item);
        }
        m_logList->scrollToBottom();
        setRunActive(false);
    });

    m_logList->addItem("Open an NRO or try Run NRO demo in the File menu.");
}

void MainWindow::buildMenuBar() {
    auto *fileMenu = menuBar()->addMenu("&File");
    m_openNroAction = fileMenu->addAction("&Open NRO...");
    m_openNroAction->setShortcut(QKeySequence::Open);
    connect(m_openNroAction, &QAction::triggered, this, &MainWindow::onOpenNro);
    m_homebrewDemoAction = fileMenu->addAction("Run NRO demo");
    connect(m_homebrewDemoAction, &QAction::triggered, this, &MainWindow::onRunHomebrewDemo);
    fileMenu->addSeparator();
    auto *quitAction = fileMenu->addAction("&Quit");
    quitAction->setMenuRole(QAction::QuitRole);
    connect(quitAction, &QAction::triggered, this, &QWidget::close);

    auto *aboutMenu = menuBar()->addMenu("&About");
    auto *codeAction = aboutMenu->addAction("See the code");
    connect(codeAction, &QAction::triggered, this, [] {
        QDesktopServices::openUrl(QUrl("https://git.eden-emu.dev/Nikilite/oboromi/"));
    });
}

void MainWindow::buildUi() {
    auto *central = new QWidget(this);
    central->setObjectName("workspace");
    const bool dark = palette().color(QPalette::Base).lightness() < 128;
    central->setStyleSheet(QStringLiteral(R"(
        QWidget#workspace { background: %1; }
        QPushButton {
            background: %2;
            border: 1px solid %3;
            border-radius: 7px;
            padding: 8px 13px;
        }
        QPushButton:hover { background: %4; }
        QPushButton:pressed { background: %3; }
        QPushButton:focus { border-color: %5; }
        QPushButton:disabled { color: palette(mid); }
        QPushButton#openNro:enabled { color: %6; border-color: %5; }
        QFrame#outputPanel {
            background: %7;
            border: 1px solid %3;
            border-radius: 8px;
        }
        QListWidget#output { background: transparent; border: none; }
        QListWidget#output::item { padding: 3px 4px; }
        QPushButton#copyResults { padding: 4px 9px; }
    )").arg(dark ? "#23212b" : "#f4f2f7",
            dark ? "#302d39" : "#ffffff",
            dark ? "#494456" : "#d4cddd",
            dark ? "#3d374b" : "#ece7f4",
            dark ? "#b29bd8" : "#7555a8",
            dark ? "#eee2ff" : "#4e357c",
            dark ? "#191820" : "#ffffff"));

    auto *layout = new QVBoxLayout(central);
    layout->setContentsMargins(22, 18, 22, 22);
    layout->setSpacing(12);

    auto *header = new QHBoxLayout;
    header->setSpacing(12);
    auto *mark = new QLabel(central);
    const QPixmap logo(":/oboromi_logo.png");
    const qreal scale = devicePixelRatioF();
    auto icon = logo.scaled(qRound(40 * scale), qRound(40 * scale),
                            Qt::KeepAspectRatio, Qt::SmoothTransformation);
    icon.setDevicePixelRatio(scale);
    mark->setPixmap(icon);
    header->addWidget(mark);
    auto *heading = new QLabel("oboromi", central);
    auto font = heading->font();
    font.setPixelSize(28);
    font.setWeight(QFont::DemiBold);
    heading->setFont(font);
    header->addWidget(heading);
    header->addStretch();
    layout->addLayout(header);

    auto *buttons = new QHBoxLayout();
    buttons->setSpacing(8);
    m_cpuButton = new QPushButton("Run CPU Tests", central);
    m_gpuButton = new QPushButton("Run GPU Tests", central);
    connect(m_cpuButton, &QPushButton::clicked, this, &MainWindow::onRunCpuTestsClicked);
    connect(m_gpuButton, &QPushButton::clicked, this, &MainWindow::onRunGpuTestsClicked);
    auto *textureButton = new QPushButton("Texture demo", central);
    connect(textureButton, &QPushButton::clicked, this, [this] { showTextureDemo(this); });
    m_nroButton = new QPushButton("Open NRO...", central);
    m_nroButton->setObjectName("openNro");
    connect(m_nroButton, &QPushButton::clicked, this, &MainWindow::onOpenNro);
    buttons->addWidget(m_nroButton);
    buttons->addWidget(textureButton);
    buttons->addWidget(m_cpuButton);
    buttons->addWidget(m_gpuButton);
    buttons->addStretch();
    layout->addLayout(buttons);

    auto *outputLabel = new QLabel("Output", central);
    auto labelFont = outputLabel->font();
    labelFont.setWeight(QFont::DemiBold);
    outputLabel->setFont(labelFont);
    layout->addWidget(outputLabel);

    auto *outputPanel = new QFrame(central);
    outputPanel->setObjectName("outputPanel");
    auto *outputLayout = new QVBoxLayout(outputPanel);
    outputLayout->setContentsMargins(8, 8, 8, 8);
    outputLayout->setSpacing(6);

    m_logList = new QListWidget(outputPanel);
    m_logList->setObjectName("output");
    m_logList->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    m_logList->setSelectionMode(QAbstractItemView::NoSelection);
    m_logList->setFocusPolicy(Qt::NoFocus);
    outputLayout->addWidget(m_logList, /*stretch=*/1);

    m_copyButton = new QPushButton("copy results", outputPanel);
    m_copyButton->setObjectName("copyResults");
    m_copyButton->setEnabled(false);
    connect(m_copyButton, &QPushButton::clicked, this, [this] {
        QStringList lines;
        lines.reserve(m_logList->count());
        for (int row = 0; row < m_logList->count(); ++row)
            lines.append(m_logList->item(row)->text());
        QGuiApplication::clipboard()->setText(lines.join('\n'));
    });
    outputLayout->addWidget(m_copyButton, 0, Qt::AlignLeft);
    layout->addWidget(outputPanel, /*stretch=*/1);

    setCentralWidget(central);
}

void MainWindow::setRunActive(bool active) {
    m_cpuButton->setEnabled(!active);
    m_gpuButton->setEnabled(!active);
    m_copyButton->setEnabled(!active);
    m_nroButton->setEnabled(!active);
    m_openNroAction->setEnabled(!active);
    m_homebrewDemoAction->setEnabled(!active);
}

void MainWindow::startRun(QFuture<std::vector<std::string>> future, const QString &message) {
    setRunActive(true);
    m_logList->clear();
    m_logList->addItem(message);
    m_logList->addItem("Running...");
    m_runWatcher.setFuture(future);
}

void MainWindow::onRunCpuTestsClicked() {
    startRun(QtConcurrent::run(RustBridge::runCpuTests), "A64 tests with rapid");
}

void MainWindow::onRunGpuTestsClicked() {
    startRun(QtConcurrent::run(RustBridge::runGpuTests), "GPU command and shader tests");
}

void MainWindow::onOpenNro() {
    QFileDialog::Options options;
#ifdef Q_OS_LINUX
    options |= QFileDialog::DontUseNativeDialog;
#endif
    const auto path = QFileDialog::getOpenFileName(this, "Open homebrew", {},
                                                   "Homebrew images (*.nro)", nullptr, options);
    if (path.isEmpty()) return;

    auto future = QtConcurrent::run([path = path.toUtf8()] {
        return RustBridge::runHomebrew(path.constData());
    });
    startRun(future, QString("Homebrew: %1").arg(QFileInfo(path).fileName()));
}

void MainWindow::onRunHomebrewDemo() {
    auto future = QtConcurrent::run([] { return RustBridge::runHomebrew(nullptr); });
    startRun(future, "NRO demo");
}
