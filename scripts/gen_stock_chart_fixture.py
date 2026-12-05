"""Write tables-core/tests/fixtures/stock-chart.xlsx (#1658): one sheet of
daily prices with two charts, a bar chart Tables reads and keeps and a
stock (open-high-low-close) chart it cannot hold, so a save must warn."""
import sys

from openpyxl import Workbook
from openpyxl.chart import BarChart, Reference, StockChart
from openpyxl.chart.axis import ChartLines

wb = Workbook()
ws = wb.active
ws.title = "Prices"
rows = [("Day", "Open", "High", "Low", "Close"),
        ("Mon", 10, 14, 9, 13), ("Tue", 13, 15, 11, 12), ("Wed", 12, 16, 12, 15)]
for r in rows:
    ws.append(r)
cats = Reference(ws, min_col=1, min_row=2, max_row=4)

bar = BarChart()
bar.title = "Close"
bar.add_data(Reference(ws, min_col=5, min_row=1, max_row=4), titles_from_data=True)
bar.set_categories(cats)
ws.add_chart(bar, "G2")

stock = StockChart()
stock.title = "Prices"
stock.add_data(Reference(ws, min_col=2, max_col=5, min_row=1, max_row=4), titles_from_data=True)
stock.set_categories(cats)
stock.hiLowLines = ChartLines()
ws.add_chart(stock, "G20")
wb.save(sys.argv[1])
