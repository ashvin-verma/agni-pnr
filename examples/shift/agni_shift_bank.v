// A bank of K shift loops used as one store of K * L words that is read and
// written in address order (a key/value cache: scanned from word 0 at every
// step, one new word written per step). Only ONE loop advances per clock: the
// others hold, so the block activity per clock is that of a single loop and
// a scan of t words costs t clocks rounded up to a multiple of L, not K * L.
//
// What is outside the macros, in standard cells: the position counters, one
// adv per loop, the K:1 mux on q, and per bit the 2:1 mux that either feeds a
// loop's q back into its d (keep the word) or takes din (replace it).
//
//   pos     the address of the word at the head: sel * L + idx.
//   dout    that word. It is valid before the edge that samples adv.
//   adv     sampled at the rising edge: move on to the next word. With we the
//           word at the head is replaced by din as it goes back in; without,
//           it is kept. Ignored while busy.
//   rewind  sampled at the rising edge, wins over adv: go back to word 0.
//           The loop in use has to finish its turn first: busy is high for
//           L - idx clocks (none when idx is 0), then pos is 0. Loops before
//           it have made a full turn, loops after it have not moved.
//   rst     position counters to 0 (synchronous). The words are not touched:
//           use it only when every loop is at its start, e.g. at power-up.
//
//   rising edge   0    1    2    3    4    5    6    7      (L = 4)
//   adv           1    1    0    1    0    0    0    1
//   we            0    0    0    1    0    0    0    0
//   rewind        0    0    0    0    1    0    0    0
//   busy before   0    0    0    0    0    1    0    0
//   pos before    0    1    2    2    3    3    0    0
//   dout before   w0   w1   w2   w2   w3   w3   w0   w0
//                                ^ w2 := din    ^ one clock to finish the turn
module agni_shift_bank #(
    parameter W = 8,
    parameter L = 16,
    parameter K = 4
) (
    input  wire                     clk,
    input  wire                     rst,
    input  wire                     adv,
    input  wire                     we,
    input  wire [W-1:0]             din,
    input  wire                     rewind,
    output wire [W-1:0]             dout,
    output wire                     busy,
    output wire [$clog2(K*L+1)-1:0] pos
);
  localparam IW = (L <= 2) ? 1 : $clog2(L);
  localparam SW = (K <= 2) ? 1 : $clog2(K);

  reg [IW-1:0] idx = {IW{1'b0}};  // advances of the loop in use since its start
  reg [SW-1:0] sel = {SW{1'b0}};  // the loop in use
  reg          fin = 1'b0;        // finishing a turn after rewind

  wire step = fin | (adv & ~rewind);
  wire last = idx == L - 1;
  wire [K*W-1:0] q;
  assign dout = q[sel*W +: W];
  assign busy = fin;
  assign pos  = sel * L + idx;

  always @(posedge clk) begin
    if (rst) begin
      idx <= {IW{1'b0}};
      sel <= {SW{1'b0}};
      fin <= 1'b0;
    end else begin
      if (step) idx <= last ? {IW{1'b0}} : idx + 1'b1;
      if (fin) begin
        if (last) begin
          fin <= 1'b0;
          sel <= {SW{1'b0}};
        end
      end else if (rewind) begin
        if (idx == 0) sel <= {SW{1'b0}};
        else fin <= 1'b1;
      end else if (adv && last) begin
        sel <= (sel == K - 1) ? {SW{1'b0}} : sel + 1'b1;
      end
    end
  end

  genvar k;
  generate
    for (k = 0; k < K; k = k + 1) begin : g_loop
      wire [W-1:0] qk = q[k*W +: W];
      agni_shift #(.W(W), .L(L)) u (
          .clk(clk),
          .adv(step && sel == k),
          .d((we && !fin) ? din : qk),  // replace the word, or keep it
          .q(q[k*W +: W])
      );
    end
  endgenerate
endmodule
