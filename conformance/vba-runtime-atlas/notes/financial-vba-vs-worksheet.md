# VBA's financial functions are not the worksheet ones (note for the Handbook, dc-759hh.7)

VBA's `Pmt IPmt PPmt PV FV NPer Rate SLN SYD DDB NPV IRR MIRR` and the worksheet's functions of the
same names take the same arguments (the worksheet's NPV takes its rate first and the flows after,
as VBA's does with an array) but are separate code. On the 223 cases of the vba-library probes
whose arguments are plain numbers, Excel VBA's captured answers
(`../../excel-measurements/vba-library/probes/P_<module>.excel.txt`) were set against Excel's
worksheet answers to the same Double arguments, the flows of NPV, IRR and MIRR as one 1xN array
(asked through Touchstone on 2026-12-07, Excel 16.0.20527.20150, AMD64 Family 23 Model 96).
Every case is in `financial-vba-vs-worksheet.tsv`.

| Function | Same bits | Both errors | Last bits apart | Signed zero | Structural |
| --- | ---: | ---: | ---: | ---: | ---: |
| SLN | 12 | 2 | 0 | 0 | 0 |
| SYD | 12 | 4 | 0 | 0 | 0 |
| DDB | 6 | 6 | 8 | 0 | 2 |
| Pmt | 4 | 1 | 12 | 0 | 0 |
| IPmt | 3 | 4 | 8 | 1 | 0 |
| PPmt | 1 | 4 | 11 | 0 | 0 |
| PV | 2 | 1 | 8 | 1 | 0 |
| FV | 6 | 0 | 9 | 0 | 0 |
| NPer | 2 | 6 | 7 | 0 | 0 |
| Rate | 0 | 2 | 5 | 0 | 1 |
| NPV | 18 | 2 | 17 | 0 | 0 |
| IRR | 0 | 5 | 11 | 0 | 3 |
| MIRR | 6 | 4 | 5 | 0 | 1 |
| All | 72 | 41 | 101 | 2 | 7 |

What differs:

- SLN and SYD agree bit for bit wherever both answer: one division or a short product.
- Pmt, IPmt, PPmt, PV and FV agree in value but usually not in the last bits: VBA keeps
  intermediates in x87 extended precision (CalcVBA models this), the worksheet does not. Most
  cases are a few units in the last place apart (Pmt(0.1, 1, 100): VBA -109.99999999999991,
  worksheet -110.00000000000003, 8 units). Where a tiny rate makes `(1 + r)^n - 1` cancel, VBA
  loses most of its digits and the worksheet keeps them: Pmt(1E-12, 360, 1000) is
  -2.7775308546674164 in VBA and -2.7777777782791664 on the worksheet (5.6e11 units apart);
  PV(1E-10, 360, -1) and FV(1E-10, 360, -1) are about 3.9e7 units apart.
- NPer(1E-12, -100, 1000): VBA 10.003552397873563, worksheet 9.999111900487863. VBA subtracts
  two logarithms, which cancels at tiny rates.
- Rate never matched to the bit (its iteration differs); Rate(10, -100, 1000) has no solution in
  VBA (error 5) while the worksheet returns -1.963e-10.
- NPV differs in the last bits on half the cases (VBA's x87 running sum), and far more where the
  flows cancel: NPV(1E-12, {1E16, -1E16, 1}) is 10000.999999999996 in VBA and
  10000.999999989996 on the worksheet; NPV(-0.999999999999, {1, 2, 3}) differs from the 8th
  digit (3.0001992709e36 against 3.0001991043e36).
- IRR never matched to the bit. VBA gives up (error 5) where the worksheet finds a root:
  {-1000, 1} (worksheet -0.999), {-100, 0.0001}, and a guess of 100; a guess of -1 is error 5 in
  VBA and #VALUE! on the worksheet.
- MIRR with a finance rate of -1 is error 5 in VBA; the worksheet returns 0.126, as for finance
  rates 0.1 and 0 (the only negative flow is at period 0, which no finance rate discounts). With
  no negative flow VBA raises 11 (Division by zero) where the worksheet gives #DIV/0!.
- Zero results: IPmt(0, 1, 12, 1200) and PV(0.1, 0, -100) are -0 in VBA and +0 on the worksheet.
- DDB with salvage above cost: VBA DDB(2400, 3000, 10, 1) = -600, worksheet 0. With a negative
  cost: VBA 0, worksheet #NUM!.
- Errors: where VBA raises 5 (Invalid procedure call) the worksheet gives #NUM!, or #DIV/0! for
  SLN with Life 0 and NPer with Rate and Pmt both 0. VBA raises 6 (Overflow) for an infinite SLN
  where the worksheet gives #NUM!.

The atlas sets `fin-edges` and `fin-shape` carry these arguments and many more for the Windows VBA
run; this note compares only answers already captured.
