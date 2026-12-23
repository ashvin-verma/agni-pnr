// Shift loop: a store that is read and written in a fixed order.
// Behavioural model of the shift macro of docs/ram_macro.md section 8 (same
// pins, same latency). It is also plain RTL: L registers of W bits in a row
// with one enable. In the flow the module is a black box that lowers to the
// macro `$__AGNI_SHIFT_{L}x{W}_` (pins C, ADV, D[W], Q[W]).
//
//   adv   sampled at the rising edge of clk, like a flop enable. When it is
//         high every word moves one place and d enters. While it is low
//         nothing moves and q holds; a held loop has no block changing.
//   d     sampled at the same edge, only when adv is high.
//   q     the oldest word: q = d delayed by L advances. Edges with adv low do
//         not count.
//
// Latency, exactly. Number the rising edges that sample adv = 1 as advancing
// edges 0, 1, 2, ... The word sampled from d at advancing edge k
//   - is on q after advancing edge k + L - 1 (in the macro: q changes after
//     the FALLING edge of that cycle, as every flop output of a macro design
//     does, and then holds until the next advance),
//   - so a register that reads q captures it at the first rising edge after
//     that, which is advancing edge k + L when the register shares adv.
// With L = 3:
//
//   rising edge   0    1    2    3    4    5
//   adv           1    1    0    1    1    1
//   d             a    b    -    c    e    f
//   q after it    0    0    0    a    b    c
//
// A loop that keeps its words feeds q back into d (a 2:1 mux per bit outside
// the macro, see agni_shift_bank.v): the word on q before an advancing edge
// is back on q after L more advancing edges.
//
// Contents at time zero: every word is 0 (the macro's settled state). There
// is no reset: a loop is cleared by writing it.
module agni_shift #(
    parameter W = 8,
    parameter L = 16
) (
    input  wire         clk,
    input  wire         adv,
    input  wire [W-1:0] d,
    output wire [W-1:0] q
);
  reg [W-1:0] m[0:L-1];
  integer i;
  initial for (i = 0; i < L; i = i + 1) m[i] = {W{1'b0}};

  always @(posedge clk) begin
    if (adv) begin
      m[0] <= d;
      for (i = 1; i < L; i = i + 1) m[i] <= m[i-1];
    end
  end
  assign q = m[L-1];
endmodule
